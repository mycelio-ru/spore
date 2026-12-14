//! Build owned native values for query bindings and record content.
use crate::Value;
use std::sync::Arc;
use surrealdb::types::{Array, Number};
use tensor::Tensor;
use thiserror::Error;

struct SharedBytes(Arc<Vec<u8>>);

impl AsRef<[u8]> for SharedBytes {
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

/// Keep the immutable Spore allocation alive through SDK parameter preparation.
pub fn shared_bytes(owner: Arc<Vec<u8>>) -> Value {
    Value::Bytes(bytes::Bytes::from_owner(SharedBytes(owner)).into())
}

/// Move a snapshot of a mutable byte view into the SDK.
pub fn owned_bytes(bytes: Vec<u8>) -> Value {
    Value::Bytes(bytes.into())
}

#[derive(Debug, PartialEq, Eq, Error)]
pub enum VectorError {
    #[error("expected a float32 tensor")]
    Dtype,
    #[error("expected tensor shape [D] or [1, D] with D > 0")]
    Shape,
    #[error("expected a nonempty sequence of packed little-endian float32 values")]
    PackedLength,
    #[error("vector coordinate {0} must be finite")]
    NonFinite(usize),
}

/// Materialize only the SDK array, in one pass over the visible coordinates.
pub fn numeric_array<T: Into<f64>>(values: impl Iterator<Item = T>) -> Result<Value, VectorError> {
    let mut array = Array::with_capacity(values.size_hint().0);
    for (index, coordinate) in values.enumerate() {
        let value = coordinate.into();
        if !value.is_finite() {
            return Err(VectorError::NonFinite(index));
        }
        array.push(Value::Number(Number::Float(value)));
    }
    Ok(Value::Array(array))
}

pub fn tensor_vector(tensor: &Tensor) -> Result<Value, VectorError> {
    if !matches!(tensor.shape(), [d] | [1, d] if *d > 0) {
        return Err(VectorError::Shape);
    }
    numeric_array(tensor.iter_f32().ok_or(VectorError::Dtype)?)
}

pub fn packed_f32_le(bytes: &[u8]) -> Result<Value, VectorError> {
    let (words, tail) = bytes.as_chunks::<4>();
    if words.is_empty() || !tail.is_empty() {
        return Err(VectorError::PackedLength);
    }
    numeric_array(words.iter().copied().map(f32::from_le_bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tensor::DType;

    #[test]
    fn native_bytes_keep_the_original_allocation() {
        let owner = Arc::new(vec![0, 7, 255]);
        let ptr = owner.as_ptr();
        let Value::Bytes(bytes) = shared_bytes(owner) else {
            panic!("expected bytes")
        };
        assert_eq!(bytes.as_ptr(), ptr);
        assert_eq!(bytes.as_ref(), [0, 7, 255]);

        let snapshot = vec![255, 0];
        let ptr = snapshot.as_ptr();
        let Value::Bytes(bytes) = owned_bytes(snapshot) else {
            panic!("expected bytes")
        };
        assert_eq!(bytes.as_ptr(), ptr);
        assert!(matches!(owned_bytes(vec![]), Value::Bytes(b) if b.is_empty()));
    }

    #[test]
    fn vector_validation_precedes_io() {
        for shape in [&[][..], &[0], &[1, 0], &[2, 2], &[1, 1, 1]] {
            let t = Tensor::from_shape(shape, DType::Float32).unwrap();
            assert_eq!(tensor_vector(&t), Err(VectorError::Shape));
        }
        let t = Tensor::from_shape(&[3], DType::Uint8).unwrap();
        assert_eq!(tensor_vector(&t), Err(VectorError::Dtype));
        for bytes in [&[][..], &[0], &[0; 5]] {
            assert_eq!(packed_f32_le(bytes), Err(VectorError::PackedLength));
        }
        for f in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let t = Tensor::from_f32(&[2], vec![1.0, f]).unwrap();
            assert_eq!(tensor_vector(&t), Err(VectorError::NonFinite(1)));
            assert_eq!(
                packed_f32_le(&f.to_le_bytes()),
                Err(VectorError::NonFinite(0))
            );
            assert_eq!(
                numeric_array([f64::from(f)].into_iter()),
                Err(VectorError::NonFinite(0))
            );
        }
    }

    #[test]
    fn vectors_use_logical_order_and_visible_bytes() {
        let t = Tensor::from_f32(&[3, 2], vec![0.0, -2.0, 0.0, 3.25, 0.0, 0.5]).unwrap();
        let view = t.slice(&[0..3, 1..2]).unwrap().transpose(&[1, 0]).unwrap();
        let numbers = [-2.0_f32, 3.25, 0.5];
        let expected = numeric_array(numbers.map(f64::from).into_iter()).unwrap();
        assert_eq!(tensor_vector(&view).unwrap(), expected);
        let mut bytes = vec![255];
        bytes.extend(numbers.into_iter().flat_map(f32::to_le_bytes));
        assert_eq!(packed_f32_le(&bytes[1..]).unwrap(), expected);
    }
}
