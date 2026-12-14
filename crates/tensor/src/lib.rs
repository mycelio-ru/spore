//! Immutable, shared CPU tensors with dynamic rank. Dense constructors use C order.

use ndarray::{ArcArray, Axis, IxDyn, Slice};
use std::{alloc::Layout, borrow::Cow, collections::TryReserveError, ops::Range};
use thiserror::Error;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DType {
    Uint8,
    Float32,
}

impl DType {
    /// Validate dimensions and storage size before importing external elements.
    pub fn element_count(self, shape: &[usize]) -> Result<usize, TensorError> {
        match self {
            Self::Uint8 => checked_len::<u8>(shape),
            Self::Float32 => checked_len::<f32>(shape),
        }
    }
}

#[derive(Debug, Error)]
pub enum TensorError {
    #[error("tensor shape exceeds addressable storage")]
    ShapeOverflow,
    #[error("shape requires {expected} elements, received {actual}")]
    LengthMismatch { expected: usize, actual: usize },
    #[error("expected {expected} axis arguments, received {actual}")]
    RankMismatch { expected: usize, actual: usize },
    #[error("slice {start}..{end} is invalid for axis {axis} of length {len}")]
    InvalidRange {
        axis: usize,
        start: usize,
        end: usize,
        len: usize,
    },
    #[error("axes must be a permutation of the input axes")]
    InvalidPermutation,
    #[error("cannot allocate tensor storage")]
    Allocation(#[from] TryReserveError),
}

// Each ArcArray owns its shape, strides and logical origin, and shares the allocation.
#[derive(Clone, Debug)]
enum Storage {
    Uint8(ArcArray<u8, IxDyn>),
    Float32(ArcArray<f32, IxDyn>),
}

#[derive(Clone, Debug)]
pub struct Tensor(Storage);

/// Packed elements in logical row-major order, borrowed when the layout allows it.
#[derive(Debug, PartialEq)]
pub enum TensorData<'a> {
    Uint8(Cow<'a, [u8]>),
    Float32(Cow<'a, [f32]>),
}

impl Tensor {
    /// Create a zero-filled tensor. An empty shape denotes a scalar.
    pub fn from_shape(shape: &[usize], dtype: DType) -> Result<Self, TensorError> {
        Ok(Self(match dtype {
            DType::Uint8 => Storage::Uint8(dense(shape, None)?),
            DType::Float32 => Storage::Float32(dense(shape, None)?),
        }))
    }

    /// Take ownership of packed row-major elements.
    pub fn from_u8(shape: &[usize], values: Vec<u8>) -> Result<Self, TensorError> {
        Ok(Self(Storage::Uint8(dense(shape, Some(values))?)))
    }

    /// Adopt an existing uint8 representation, preserving its origin and strides.
    pub fn from_shared_u8(array: ArcArray<u8, IxDyn>) -> Self {
        Self(Storage::Uint8(array))
    }

    /// Clone the returned handle to retain the representation independently.
    pub fn shared_u8(&self) -> Option<&ArcArray<u8, IxDyn>> {
        match &self.0 {
            Storage::Uint8(array) => Some(array),
            Storage::Float32(_) => None,
        }
    }

    /// Take ownership of packed row-major elements.
    pub fn from_f32(shape: &[usize], values: Vec<f32>) -> Result<Self, TensorError> {
        Ok(Self(Storage::Float32(dense(shape, Some(values))?)))
    }

    pub fn dtype(&self) -> DType {
        match self.0 {
            Storage::Uint8(_) => DType::Uint8,
            Storage::Float32(_) => DType::Float32,
        }
    }

    pub fn shape(&self) -> &[usize] {
        match &self.0 {
            Storage::Uint8(array) => array.shape(),
            Storage::Float32(array) => array.shape(),
        }
    }

    /// Select one half-open range per axis, preserving rank and sharing storage.
    pub fn slice(&self, ranges: &[Range<usize>]) -> Result<Self, TensorError> {
        self.check_rank(ranges.len())?;
        for (axis, (range, &len)) in ranges.iter().zip(self.shape()).enumerate() {
            if range.start > range.end || range.end > len {
                return Err(TensorError::InvalidRange {
                    axis,
                    start: range.start,
                    end: range.end,
                    len,
                });
            }
        }
        Ok(Self(match &self.0 {
            Storage::Uint8(a) => Storage::Uint8(sliced(a, ranges)),
            Storage::Float32(a) => Storage::Float32(sliced(a, ranges)),
        }))
    }

    /// Output axis i is input axis axes[i]. Elements remain in the original allocation.
    pub fn transpose(&self, axes: &[usize]) -> Result<Self, TensorError> {
        self.check_rank(axes.len())?;
        let mut seen = vec![false; axes.len()];
        for &axis in axes {
            let slot = seen.get_mut(axis).ok_or(TensorError::InvalidPermutation)?;
            if *slot {
                return Err(TensorError::InvalidPermutation);
            }
            *slot = true;
        }
        let axes = IxDyn(axes);
        Ok(Self(match &self.0 {
            Storage::Uint8(a) => Storage::Uint8(a.clone().permuted_axes(axes)),
            Storage::Float32(a) => Storage::Float32(a.clone().permuted_axes(axes)),
        }))
    }

    /// Preserve logical row-major order. Compatible strides reuse the shared buffer.
    pub fn reshape(&self, shape: &[usize]) -> Result<Self, TensorError> {
        Ok(Self(match &self.0 {
            Storage::Uint8(a) => Storage::Uint8(reshaped(a, shape)?),
            Storage::Float32(a) => Storage::Float32(reshaped(a, shape)?),
        }))
    }

    /// Visit float32 elements in logical row-major order, including strided views.
    pub fn iter_f32(&self) -> Option<impl ExactSizeIterator<Item = f32> + '_> {
        match &self.0 {
            Storage::Float32(array) => Some(array.iter().copied()),
            Storage::Uint8(_) => None,
        }
    }

    pub fn dense_data(&self) -> TensorData<'_> {
        match &self.0 {
            Storage::Uint8(a) => TensorData::Uint8(row_major_data(a)),
            Storage::Float32(a) => TensorData::Float32(row_major_data(a)),
        }
    }

    fn check_rank(&self, actual: usize) -> Result<(), TensorError> {
        let expected = self.shape().len();
        if actual != expected {
            return Err(TensorError::RankMismatch { expected, actual });
        }
        Ok(())
    }
}

fn sliced<T>(array: &ArcArray<T, IxDyn>, ranges: &[Range<usize>]) -> ArcArray<T, IxDyn> {
    let mut view = array.clone();
    for (axis, range) in ranges.iter().enumerate() {
        view.slice_axis_inplace(Axis(axis), Slice::from(range.clone()));
    }
    view
}

fn reshaped<T: Clone>(
    array: &ArcArray<T, IxDyn>,
    shape: &[usize],
) -> Result<ArcArray<T, IxDyn>, TensorError> {
    let expected = checked_len::<T>(shape)?;
    let actual = array.len();
    if expected != actual {
        return Err(TensorError::LengthMismatch { expected, actual });
    }
    array
        .clone()
        .into_shape_clone(IxDyn(shape))
        .map_err(|_| TensorError::ShapeOverflow)
}

fn row_major_data<T: Copy>(array: &ArcArray<T, IxDyn>) -> Cow<'_, [T]> {
    match array.as_slice() {
        Some(values) => Cow::Borrowed(values),
        None => Cow::Owned(array.iter().copied().collect()),
    }
}

fn checked_len<T>(shape: &[usize]) -> Result<usize, TensorError> {
    // ndarray requires even an empty array's nonzero axes to fit signed indexing.
    let extent = shape
        .iter()
        .filter(|&&axis| axis != 0)
        .try_fold(1isize, |n, &axis| {
            n.checked_mul(isize::try_from(axis).ok()?)
        })
        .ok_or(TensorError::ShapeOverflow)?;
    let len = if shape.contains(&0) {
        0
    } else {
        extent as usize
    };
    Layout::array::<T>(len).map_err(|_| TensorError::ShapeOverflow)?;

    Ok(len)
}

fn dense<T: Default + Clone>(
    shape: &[usize],
    values: Option<Vec<T>>,
) -> Result<ArcArray<T, IxDyn>, TensorError> {
    let len = checked_len::<T>(shape)?;
    let values = match values {
        Some(values) => {
            if values.len() != len {
                return Err(TensorError::LengthMismatch {
                    expected: len,
                    actual: values.len(),
                });
            }
            values
        }
        None => {
            let mut values = Vec::new();
            values.try_reserve_exact(len)?;
            values.resize(len, T::default());
            values
        }
    };
    ArcArray::from_shape_vec(IxDyn(shape), values).map_err(|_| TensorError::ShapeOverflow)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_filled_scalars_empty_axes_and_matrices() {
        for dtype in [DType::Uint8, DType::Float32] {
            for (shape, len) in [(&[][..], 1), (&[2, 0, 3], 0), (&[2, 3], 6)] {
                let tensor = Tensor::from_shape(shape, dtype).unwrap();
                assert_eq!(tensor.shape(), shape);
                assert_eq!(tensor.dtype(), dtype);
                match tensor.0 {
                    Storage::Uint8(a) => assert_eq!(a.as_slice().unwrap(), vec![0; len]),
                    Storage::Float32(a) => assert_eq!(a.as_slice().unwrap(), vec![0.0; len]),
                }
            }
        }
    }

    #[test]
    fn takes_ownership_and_shares_data_in_c_order() {
        let values = vec![3, 5, 7, 11, 13, 17];
        let ptr = values.as_ptr();
        let tensor = Tensor::from_u8(&[2, 3], values).unwrap();
        let shared = tensor.clone();
        drop(tensor);
        let Storage::Uint8(a) = shared.0 else {
            unreachable!()
        };
        assert_eq!(a.as_ptr(), ptr);
        assert_eq!(a.strides(), &[3, 1]);
        assert_eq!(a[[1, 0]], 11);

        let tensor = Tensor::from_f32(&[2, 2], vec![-0.5, 1.25, 2.5, 3.75]).unwrap();
        let Storage::Float32(a) = tensor.0 else {
            unreachable!()
        };
        assert_eq!(a[[1, 0]], 2.5);
    }

    #[test]
    fn rejects_wrong_length_and_unrepresentable_shapes_before_allocating() {
        assert!(matches!(
            Tensor::from_u8(&[], vec![]),
            Err(TensorError::LengthMismatch {
                expected: 1,
                actual: 0
            })
        ));
        assert!(matches!(
            Tensor::from_f32(&[0], vec![1.0]),
            Err(TensorError::LengthMismatch {
                expected: 0,
                actual: 1
            })
        ));
        for shape in [
            &[usize::MAX][..],
            &[isize::MAX as usize, 2],
            &[0, usize::MAX, 2],
        ] {
            assert!(matches!(
                Tensor::from_shape(shape, DType::Uint8),
                Err(TensorError::ShapeOverflow)
            ));
        }
        let count = isize::MAX as usize / size_of::<f32>() + 1;
        assert!(matches!(
            Tensor::from_shape(&[count], DType::Float32),
            Err(TensorError::ShapeOverflow)
        ));
    }

    #[test]
    fn strided_views_survive_the_parent_and_reshape_in_logical_order() {
        let values = vec![0, 1, 2, 3, 4, 5];
        let first_column_offset = values[1..].as_ptr();
        let parent = Tensor::from_u8(&[2, 3], values).unwrap();
        let columns = parent.slice(&[0..2, 1..3]).unwrap();
        drop(parent);
        let transposed = columns.transpose(&[1, 0]).unwrap();
        for tensor in [&columns, &transposed] {
            let Storage::Uint8(a) = &tensor.0 else {
                unreachable!()
            };
            assert_eq!(a.as_ptr(), first_column_offset);
        }
        let TensorData::Uint8(Cow::Owned(mut packed)) = columns.dense_data() else {
            panic!("strided columns require packing");
        };
        assert_eq!(packed, [1, 2, 4, 5]);
        packed[0] = 99;
        let flat = transposed.reshape(&[4]).unwrap();
        let TensorData::Uint8(Cow::Borrowed(data)) = flat.dense_data() else {
            panic!("reshaped vector should already be dense");
        };
        assert_ne!(data.as_ptr(), first_column_offset);
        assert_eq!(data, [1, 4, 2, 5]);
    }

    #[test]
    fn borrows_offset_ranges_and_shares_reshape_compatible_strides() {
        let values = vec![0., 1., 2., 3., 4., 5.];
        let row_start = values[3..].as_ptr();
        let parent = Tensor::from_f32(&[2, 3], values).unwrap();
        let row = parent.slice(&[1..2, 0..3]).unwrap().reshape(&[3]).unwrap();
        let TensorData::Float32(Cow::Borrowed(data)) = row.dense_data() else {
            panic!("row should borrow an offset slice");
        };
        assert_eq!(data.as_ptr(), row_start);
        assert_eq!(data, [3., 4., 5.]);

        let column = parent.slice(&[0..2, 0..1]).unwrap().reshape(&[2]).unwrap();
        let (Storage::Float32(a), Storage::Float32(b)) = (&column.0, &parent.0) else {
            unreachable!()
        };
        assert_eq!(a.as_ptr(), b.as_ptr());
        assert_eq!(a.strides(), &[3]);

        let transposed = parent.transpose(&[1, 0]).unwrap();
        let TensorData::Float32(Cow::Owned(data)) = transposed.dense_data() else {
            panic!("physical order of a transposed matrix is not logical row-major order");
        };
        assert_eq!(data, [0., 3., 1., 4., 2., 5.]);
    }

    #[test]
    fn validates_axes_ranges_and_shapes_including_empty_and_scalar_cases() {
        let t = Tensor::from_shape(&[2, 3], DType::Uint8).unwrap();
        assert!(matches!(
            t.slice(&[]),
            Err(TensorError::RankMismatch { .. })
        ));
        for range in [Range { start: 2, end: 1 }, 0..4] {
            assert!(matches!(
                t.slice(&[0..2, range]),
                Err(TensorError::InvalidRange { axis: 1, .. })
            ));
        }
        for axes in [&[0][..], &[0, 0], &[2, 0]] {
            assert!(t.transpose(axes).is_err());
        }
        assert!(matches!(
            t.reshape(&[5]),
            Err(TensorError::LengthMismatch { .. })
        ));
        assert!(matches!(
            t.reshape(&[0, usize::MAX]),
            Err(TensorError::ShapeOverflow)
        ));
        let empty = t.slice(&[2..2, 1..3]).unwrap().transpose(&[1, 0]).unwrap();
        assert_eq!(empty.shape(), &[2, 0]);
        assert_eq!(empty.reshape(&[0]).unwrap().shape(), &[0]);

        let scalar = Tensor::from_u8(&[], vec![7])
            .unwrap()
            .slice(&[])
            .unwrap()
            .transpose(&[])
            .unwrap();
        assert_eq!(
            scalar.reshape(&[1]).unwrap().dense_data(),
            TensorData::Uint8(Cow::Borrowed(&[7]))
        );
    }
}
