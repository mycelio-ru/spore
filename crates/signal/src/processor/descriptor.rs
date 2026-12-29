use crate::Result;
use signal_processor_abi::*;
use std::{
    collections::BTreeMap,
    ffi::{CStr, CString, c_char},
    mem::size_of,
    slice,
};

#[derive(Clone, Debug, PartialEq, PartialOrd)]
pub enum Value {
    Bool(bool),
    Integer(i64),
    Real(f64),
    String(CString),
}

/// Parse an exact number of hertz. SI prefixes have the same decimal scale as bytes.
pub fn frequency_hz(text: &str) -> Option<u64> {
    let value = text.strip_suffix("Hz")?;
    let split = value
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(value.len());
    let (number, unit) = value.split_at(split);
    let places = match unit {
        "" => 0,
        "k" => 3,
        "M" => 6,
        "G" => 9,
        _ => return None,
    };
    if let Some((whole, fraction)) = number.split_once('.') {
        if whole.is_empty()
            || fraction.is_empty()
            || fraction.contains('.')
            || fraction.len() > places
        {
            return None;
        }
    }
    parse_size::parse_size(value).ok()
}

fn type_name(tag: u32) -> &'static str {
    match tag {
        SPORE_BOOL => "bool",
        SPORE_I64 => "i64",
        SPORE_F64 => "f64",
        SPORE_STRING => "string",
        _ => "unknown",
    }
}

impl Value {
    pub(super) fn from_toml(value: &toml::Value) -> Result<Self> {
        Ok(match value {
            toml::Value::Boolean(v) => Self::Bool(*v),
            toml::Value::Integer(v) => Self::Integer(*v),
            toml::Value::Float(v) if v.is_finite() => Self::Real(*v),
            toml::Value::String(v) => Self::String(CString::new(v.as_str())?),
            _ => return Err(crate::Error::ValueType),
        })
    }

    pub(super) fn raw(&self) -> SporeValue {
        let (type_, data) = match self {
            Self::Bool(v) => (
                SPORE_BOOL,
                SporeScalar {
                    boolean: u8::from(*v),
                },
            ),
            Self::Integer(v) => (SPORE_I64, SporeScalar { integer: *v }),
            Self::Real(v) => (SPORE_F64, SporeScalar { real: *v }),
            Self::String(v) => (SPORE_STRING, SporeScalar { string: v.as_ptr() }),
        };
        SporeValue { type_, data }
    }

    // The trusted plugin supplies a valid union member for the tag and live C strings.
    pub(super) unsafe fn copy(raw: &SporeValue, expected: u32) -> Result<Self> {
        if raw.type_ != expected {
            return Err(crate::Error::TypeMismatch(format!(
                "expected type {expected}, got {}",
                raw.type_
            )));
        }
        unsafe {
            Ok(match raw.type_ {
                SPORE_BOOL => {
                    if raw.data.boolean > 1 {
                        return Err(crate::Error::Boolean);
                    }
                    Self::Bool(raw.data.boolean == 1)
                }
                SPORE_I64 => Self::Integer(raw.data.integer),
                SPORE_F64 => {
                    if !raw.data.real.is_finite() {
                        return Err(crate::Error::Finite);
                    }
                    Self::Real(raw.data.real)
                }
                SPORE_STRING => Self::String(CString::new(text(raw.data.string)?)?),
                tag => {
                    return Err(crate::Error::UnknownType(format!(
                        "unknown value type {tag}"
                    )));
                }
            })
        }
    }
}

pub struct Property {
    pub unit: Option<String>,
    pub description: Option<String>,
    pub value_type: u32,
    pub flags: u32,
    pub minimum: Option<Value>,
    pub maximum: Option<Value>,
    pub default_value: Option<Value>,
    pub allowed: Vec<Value>,
}

impl Property {
    pub(super) fn check(&self, value: &Value) -> Result<()> {
        if value.raw().type_ != self.value_type {
            return Err(crate::Error::TypeMismatch(format!(
                "expected type {}, got {}",
                type_name(self.value_type),
                type_name(value.raw().type_)
            )));
        }
        if let Value::String(text) = value {
            text.to_str()
                .map_err(|source| crate::Error::Utf8(Box::new(source)))?;
        }
        if matches!(value, Value::Real(x) if !x.is_finite()) {
            return Err(crate::Error::Finite);
        }
        if !(self.minimum.as_ref().is_none_or(|min| value >= min)) {
            return Err(crate::Error::Minimum);
        }
        if !(self.maximum.as_ref().is_none_or(|max| value <= max)) {
            return Err(crate::Error::Maximum);
        }
        if !(self.allowed.is_empty() || self.allowed.contains(value)) {
            return Err(crate::Error::Allowed);
        }
        Ok(())
    }
}

pub struct Port {
    pub kind: u32,
    pub required: bool,
    pub modes: Vec<SporeMode>,
}

pub struct Descriptor {
    pub inputs: BTreeMap<String, Port>,
    pub outputs: BTreeMap<String, Port>,
    pub params: BTreeMap<String, Property>,
    pub variables: BTreeMap<String, Property>,
}

// Foreign allocations and their lengths must be valid for the duration of the call.
// Check representable extent and alignment before constructing any Rust reference.
unsafe fn array<'a, T>(ptr: *const T, count: u32) -> Result<&'a [T]> {
    if count == 0 {
        return Ok(&[]);
    }
    if !(!ptr.is_null() && ptr.is_aligned()) {
        return Err(crate::Error::Array(format!(
            "null or misaligned array with {count} elements"
        )));
    }
    if count as usize > isize::MAX as usize / size_of::<T>() {
        return Err(crate::Error::ArraySize);
    }
    Ok(unsafe { slice::from_raw_parts(ptr, count as usize) })
}

unsafe fn text(ptr: *const c_char) -> Result<String> {
    if ptr.is_null() {
        return Err(crate::Error::NullString);
    }
    Ok(unsafe { CStr::from_ptr(ptr) }.to_str()?.to_owned())
}

unsafe fn name(ptr: *const c_char) -> Result<String> {
    let name = unsafe { text(ptr)? };
    if name.trim().is_empty() {
        return Err(crate::Error::EmptyName);
    }
    Ok(name)
}

unsafe fn copy_property(entry: &SporeProperty, params: bool) -> Result<Property> {
    let tag = entry.type_;
    if !(matches!(tag, SPORE_BOOL | SPORE_I64 | SPORE_F64 | SPORE_STRING)) {
        return Err(crate::Error::PropertyType(format!("unknown type {tag}")));
    }
    let flags = entry.flags;
    if params {
        if !(matches!(flags, 0 | SPORE_REQUIRED)) {
            return Err(crate::Error::Flags(format!(
                "invalid parameter flags {flags}"
            )));
        }
    } else {
        if !(matches!(flags, SPORE_READ_ONLY | SPORE_WRITE_ONLY | SPORE_READ_WRITE)) {
            return Err(crate::Error::VariableAccess(format!(
                "invalid variable access {flags}"
            )));
        }
    }
    if !(entry.default_value.is_null() || (params && flags != SPORE_REQUIRED)) {
        return Err(crate::Error::Optional);
    }
    if !(matches!(tag, SPORE_I64 | SPORE_F64)
        || (entry.minimum.is_null() && entry.maximum.is_null()))
    {
        return Err(crate::Error::Numeric);
    };
    let optional_value = |ptr: *const SporeValue| -> Result<Option<Value>> {
        if !ptr.is_aligned() {
            return Err(crate::Error::Alignment);
        }
        unsafe {
            ptr.as_ref()
                .map(|value| Value::copy(value, tag))
                .transpose()
        }
    };
    let optional_text =
        |ptr: *const c_char| (!ptr.is_null()).then(|| unsafe { text(ptr) }).transpose();
    let mut property = Property {
        unit: optional_text(entry.unit)?,
        description: optional_text(entry.description)?,
        value_type: tag,
        flags,
        minimum: optional_value(entry.minimum)?,
        maximum: optional_value(entry.maximum)?,
        default_value: optional_value(entry.default_value)?,
        allowed: Vec::new(),
    };
    if let (Some(min), Some(max)) = (&property.minimum, &property.maximum) {
        if min > max {
            return Err(crate::Error::Bounds);
        }
    }
    let mut allowed = Vec::new();
    for raw in unsafe { array(entry.allowed, entry.allowed_count)? } {
        let value = unsafe { Value::copy(raw, tag)? };
        property
            .check(&value)
            .map_err(|source| crate::Error::AllowedValue(Box::new(source)))?;
        if allowed.contains(&value) {
            return Err(crate::Error::DuplicateValue);
        }
        allowed.push(value);
    }
    property.allowed = allowed;
    if let Some(value) = &property.default_value {
        property
            .check(value)
            .map_err(|source| crate::Error::DefaultValue(Box::new(source)))?;
    }
    Ok(property)
}

unsafe fn properties(
    entries: &[SporeProperty],
    params: bool,
) -> Result<BTreeMap<String, Property>> {
    let mut result = BTreeMap::new();
    for entry in entries {
        let name = unsafe { name(entry.name)? };
        if result.contains_key(&name) {
            return Err(crate::Error::DuplicateProperty(format!(
                "duplicate property '{name}'"
            )));
        }
        let property = unsafe { copy_property(entry, params) }.map_err(|source| {
            crate::Error::Property(format!("property '{name}'"), Box::new(source))
        })?;
        result.insert(name, property);
    }
    Ok(result)
}

unsafe fn ports(entries: &[SporePort]) -> Result<BTreeMap<String, Port>> {
    let mut ports = BTreeMap::new();
    for entry in entries {
        let name = unsafe { name(entry.name)? };
        if ports.contains_key(&name) {
            return Err(crate::Error::DuplicatePort(format!(
                "duplicate port '{name}'"
            )));
        }
        if !(entry.required <= 1 && matches!(entry.kind, SPORE_IQ | SPORE_PCM | SPORE_EVENT)) {
            return Err(crate::Error::PortKind(format!(
                "port '{name}': invalid kind or required flag"
            )));
        }
        let modes = unsafe { array(entry.modes, entry.mode_count)? };
        if modes.is_empty() != (entry.kind == SPORE_EVENT) {
            return Err(crate::Error::PortCount(format!(
                "port '{name}': invalid mode count"
            )));
        }
        for mode in modes {
            // Preserve future format codes for negotiation.
            let kind_ok = mode.format != 0 && mode.kind().is_none_or(|kind| kind == entry.kind);
            if !(kind_ok
                && mode.layout != 0
                && mode.sample_rate_hz.is_finite()
                && mode.sample_rate_hz >= 0.0)
            {
                return Err(crate::Error::PortFormat(format!(
                    "port '{name}': invalid format, layout or rate"
                )));
            };
            if !(matches!(mode.scale, SPORE_SCALE_ANY | SPORE_SCALE_KNOWN)
                || (mode.scale == SPORE_SCALE_EXACT
                    && mode.zero_code.is_finite()
                    && mode.full_scale.is_finite()
                    && mode.full_scale > 0.0))
            {
                return Err(crate::Error::Amplitude(format!(
                    "port '{name}': invalid amplitude scale"
                )));
            };
        }
        ports.insert(
            name,
            Port {
                kind: entry.kind,
                required: entry.required == 1,
                modes: modes.to_vec(),
            },
        );
    }
    Ok(ports)
}

impl Descriptor {
    pub(super) unsafe fn copy(ptr: *const SporeDescriptor) -> Result<Self> {
        if !(!ptr.is_null() && ptr.cast::<u32>().is_aligned()) {
            return Err(crate::Error::Descriptor);
        }
        let size = unsafe { ptr.cast::<u32>().read() } as usize;
        if !(size >= size_of::<SporeDescriptor>() && ptr.is_aligned()) {
            return Err(crate::Error::DescriptorSize(format!(
                "invalid descriptor size or alignment ({size} bytes)"
            )));
        }
        unsafe {
            let d = &*ptr;
            let inputs = ports(array(d.inputs, d.input_count)?)?;
            let outputs = ports(array(d.outputs, d.output_count)?)?;
            if inputs.keys().any(|name| outputs.contains_key(name)) {
                return Err(crate::Error::SharedName);
            }
            Ok(Self {
                inputs,
                outputs,
                params: properties(array(d.params, d.param_count)?, true)?,
                variables: properties(array(d.variables, d.variable_count)?, false)?,
            })
        }
    }
}
