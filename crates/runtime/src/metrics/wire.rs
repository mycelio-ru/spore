use anyhow::Result;
use prometheus::{
    Encoder, ProtobufEncoder, TextEncoder,
    proto::{Gauge, MetricFamily, MetricType},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Text,
    Protobuf,
}

impl Format {
    pub fn content_type(self) -> &'static str {
        match self {
            Self::Text => prometheus::TEXT_FORMAT,
            Self::Protobuf => prometheus::PROTOBUF_FORMAT,
        }
    }

    pub fn encode(self, families: Vec<MetricFamily>) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        if self == Self::Protobuf {
            ProtobufEncoder::new().encode(&families, &mut bytes)?;
        } else {
            let encoder = TextEncoder::new();
            for mut f in families {
                if f.get_field_type() != MetricType::UNTYPED {
                    encoder.encode(std::slice::from_ref(&f), &mut bytes)?;
                    continue;
                }
                // rust-prometheus 0.14 panics on untyped; gauge has identical sample syntax.
                f.set_field_type(MetricType::GAUGE);
                for m in &mut f.metric {
                    let mut g = Gauge::new();
                    g.set_value(m.untyped.value());
                    m.set_gauge(g);
                }
                let header = format!("# TYPE {} gauge\n", f.name());
                let encoded = encoder.encode_to_string(std::slice::from_ref(&f))?;
                for line in encoded.split_inclusive('\n') {
                    if line == header {
                        bytes
                            .extend_from_slice(format!("# TYPE {} untyped\n", f.name()).as_bytes());
                    } else {
                        bytes.extend_from_slice(line.as_bytes());
                    }
                }
            }
        }
        Ok(bytes)
    }
}
