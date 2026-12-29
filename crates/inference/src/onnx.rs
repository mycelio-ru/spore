pub(crate) mod library;

use crate::ModelProvider;
use crate::Result;
use ndarray::ArrayViewD;
use ort::{
    session::{Session, builder::AutoDevicePolicy},
    value::{DynValue, Outlet, TensorElementType, TensorRef, ValueRef, ValueType},
};
use std::{collections::BTreeMap, path::Path};
use tensor::{DType, Tensor, TensorData};

pub(crate) struct OnnxSession(Session);

impl OnnxSession {
    pub(crate) fn open(path: &Path, provider: ModelProvider) -> Result<Self> {
        let cuda = match provider {
            ModelProvider::Cpu => None,
            ModelProvider::Cuda { device_id } => {
                if device_id < 0 {
                    return Err(crate::Error::DeviceId);
                }
                Some(
                    ort::ep::CUDA::default()
                        .with_device_id(device_id)
                        .build()
                        .error_on_failure(),
                )
            }
        };
        let environment = library::init()?;
        let builder = Session::builder(&environment)?;
        let mut builder = match cuda {
            Some(cuda) => builder
                .with_execution_providers([cuda])
                .map_err(ort::Error::<()>::from)
                .map_err(crate::Error::Cuda)?,
            None => builder
                .with_auto_device(AutoDevicePolicy::PreferCPU)
                .map_err(ort::Error::<()>::from)?,
        };
        let session = builder.commit_from_file(path)?;
        if session.inputs().len() != 1 {
            return Err(crate::Error::InputCount(format!(
                "expected one model input, got {}",
                session.inputs().len()
            )));
        }
        if session.outputs().is_empty() {
            return Err(crate::Error::MissingOutput);
        }
        for port in session.inputs().iter().chain(session.outputs()) {
            if !(matches!(
                port.dtype().tensor_type(),
                Some(TensorElementType::Float32 | TensorElementType::Uint8)
            )) {
                return Err(crate::Error::PortType(format!(
                    "unsupported type {} for '{}'",
                    port.dtype(),
                    port.name()
                )));
            };
        }
        Ok(Self(session))
    }

    pub(crate) fn run(&mut self, input: &Tensor) -> Result<BTreeMap<String, Tensor>> {
        validate_input(&self.0.inputs()[0], input)?;
        let data = input.dense_data();
        let value = input_value(input.shape(), &data)?;
        // Synchronous Run with CPU inputs and outputs lets ORT own and synchronize device transfers.
        let outputs = self.0.run(ort::inputs![value])?;
        outputs
            .into_iter()
            .map(|(name, value)| {
                let tensor = output_tensor(&value)
                    .map_err(|e| crate::Error::Output(name.to_string(), Box::new(e)))?;
                Ok((name.to_owned(), tensor))
            })
            .collect()
    }
}

fn validate_input(port: &Outlet, input: &Tensor) -> Result<()> {
    let ValueType::Tensor { ty, shape, .. } = port.dtype() else {
        return Err(crate::Error::ExpectedTensor(format!(
            "expected a tensor input for '{}'",
            port.name()
        )));
    };
    let name = port.name();
    let actual_type = match input.dtype() {
        DType::Uint8 => TensorElementType::Uint8,
        DType::Float32 => TensorElementType::Float32,
    };
    if *ty != actual_type {
        return Err(crate::Error::InputType(format!(
            "input '{name}': expected {ty}, got {actual_type}"
        )));
    }
    if shape.len() != input.shape().len() {
        return Err(crate::Error::InputRank(format!(
            "input '{name}': expected rank {}, got {}",
            shape.len(),
            input.shape().len()
        )));
    }
    for (axis, (&expected, &actual)) in shape.iter().zip(input.shape()).enumerate() {
        if !(expected == -1 || usize::try_from(expected) == Ok(actual)) {
            return Err(crate::Error::InputDimension(format!(
                "input '{name}' axis {axis}: expected {expected}, got {actual}"
            )));
        }
    }
    Ok(())
}

// The ORT view borrows either the tensor's original range or the packed Cow buffer.
fn input_value<'a>(shape: &[usize], data: &'a TensorData<'_>) -> Result<ValueRef<'a>> {
    Ok(match data {
        TensorData::Float32(values) => {
            TensorRef::from_array_view(ArrayViewD::from_shape(shape, values.as_ref())?)?.into_dyn()
        }
        TensorData::Uint8(values) => {
            TensorRef::from_array_view(ArrayViewD::from_shape(shape, values.as_ref())?)?.into_dyn()
        }
    })
}

fn output_tensor(value: &DynValue) -> Result<Tensor> {
    let dtype = value.dtype();
    let shape = dtype
        .tensor_shape()
        .ok_or(crate::Error::OutputTensor)?
        .iter()
        .copied()
        .map(usize::try_from)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(match dtype.tensor_type() {
        Some(TensorElementType::Float32) => {
            Tensor::from_f32(&shape, copy_elements(value, &shape)?)?
        }
        Some(TensorElementType::Uint8) => Tensor::from_u8(&shape, copy_elements(value, &shape)?)?,
        _ => {
            return Err(crate::Error::OutputType(format!(
                "unsupported ONNX output type {dtype}"
            )));
        }
    })
}

// ORT may return a null data pointer for an empty output.
fn copy_elements<T: ort::value::PrimitiveTensorElementType + Copy>(
    value: &DynValue,
    shape: &[usize],
) -> Result<Vec<T>> {
    if shape.contains(&0) {
        return Ok(Vec::new());
    }
    Ok(value.try_extract_tensor::<T>()?.1.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Cow;

    #[test]
    fn ort_borrows_dense_ranges_and_the_single_packed_buffer() -> Result<()> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/project/inference/model/dynamic.onnx");
        let _session = OnnxSession::open(&path, ModelProvider::Cpu)?;
        let bytes: Vec<u8> = (0..12).collect();
        let base = bytes.as_ptr();
        let parent = Tensor::from_u8(&[4, 3], bytes)?;
        let rows = parent.slice(&[1..3, 0..3])?;
        let transposed = rows.transpose(&[1, 0])?;
        for (tensor, start) in [(&parent, 0), (&rows, 3)] {
            let data = tensor.dense_data();
            assert!(matches!(data, TensorData::Uint8(Cow::Borrowed(_))));
            let ort_value = input_value(tensor.shape(), &data)?;
            assert_eq!(
                ort_value.try_extract_tensor::<u8>()?.1.as_ptr(),
                base.wrapping_add(start)
            );
        }

        let data = transposed.dense_data();
        let TensorData::Uint8(Cow::Owned(packed)) = &data else {
            panic!("expected packed input")
        };
        let ort_value = input_value(transposed.shape(), &data)?;
        let (_, values) = ort_value.try_extract_tensor::<u8>()?;
        assert_eq!(values, &[3, 6, 4, 7, 5, 8]);
        assert_eq!(values.as_ptr(), packed.as_ptr());
        Ok(())
    }
}
