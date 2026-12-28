use super::*;
use crate::metrics::family::{Integer, Snapshot};
use boa_engine::{JsBigInt, object::ObjectInitializer};
use prometheus::proto::{Metric as Sample, MetricType};

pub(super) fn integer(value: Integer) -> JsValue {
    match value {
        Integer::Signed(i) => JsBigInt::from(i).into(),
        Integer::Unsigned(i) => JsBigInt::from(i).into(),
    }
}

fn labels<'a>(pairs: impl Iterator<Item = (&'a str, &'a str)>, ctx: &mut Context) -> JsValue {
    let mut object = ObjectInitializer::new(ctx);
    for (name, value) in pairs {
        object.property(js_string!(name), js_string!(value), Attribute::all());
    }
    object.build().into()
}

pub(super) fn descriptors(
    descs: &[prometheus::core::Desc],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let mut values = Vec::new();
    let mut batch = Batch::default();
    for d in descs {
        batch.step(ctx)?;
        let names = JsArray::from_iter(
            d.variable_labels
                .iter()
                .map(|n| JsValue::from(js_string!(n.as_str()))),
            ctx,
        );
        let constants = labels(
            d.const_label_pairs.iter().map(|p| (p.name(), p.value())),
            ctx,
        );
        values.push(
            ObjectInitializer::new(ctx)
                .property(
                    js_string!("name"),
                    js_string!(d.fq_name.as_str()),
                    Attribute::all(),
                )
                .property(
                    js_string!("help"),
                    js_string!(d.help.as_str()),
                    Attribute::all(),
                )
                .property(js_string!("labelNames"), names, Attribute::all())
                .property(js_string!("constLabels"), constants, Attribute::all())
                .build()
                .into(),
        );
    }
    Ok(JsArray::from_iter(values, ctx).into())
}

pub(super) fn families(snapshots: Vec<Snapshot>, ctx: &mut Context) -> JsResult<JsValue> {
    let mut values = Vec::new();
    let mut batch = Batch::default();
    for family in snapshots {
        let samples = family
            .samples
            .iter()
            .map(|(metric, n)| {
                batch.step(ctx)?;
                sample(metric, *n, family.kind, ctx)
            })
            .collect::<JsResult<Vec<_>>>()?;
        let samples = JsArray::from_iter(samples, ctx);
        let metric_type = match family.kind {
            MetricType::COUNTER => "counter",
            MetricType::GAUGE => "gauge",
            MetricType::HISTOGRAM => "histogram",
            MetricType::SUMMARY => "summary",
            MetricType::UNTYPED => "untyped",
        };
        values.push(
            ObjectInitializer::new(ctx)
                .property(
                    js_string!("name"),
                    js_string!(family.name),
                    Attribute::all(),
                )
                .property(
                    js_string!("help"),
                    js_string!(family.help),
                    Attribute::all(),
                )
                .property(
                    js_string!("type"),
                    js_string!(metric_type),
                    Attribute::all(),
                )
                .property(js_string!("metrics"), samples, Attribute::all())
                .build()
                .into(),
        );
    }
    Ok(JsArray::from_iter(values, ctx).into())
}

pub(super) fn sample(
    metric: &Sample,
    exact: Option<Integer>,
    metric_type: MetricType,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let label_values = labels(
        metric.get_label().iter().map(|l| (l.name(), l.value())),
        ctx,
    );
    let object = ObjectInitializer::new(ctx)
        .property(js_string!("labels"), label_values, Attribute::all())
        .build();
    if let Some(ts) = metric.timestamp_ms {
        object.create_data_property_or_throw(js_string!("timestampMs"), JsBigInt::from(ts), ctx)?;
    }
    match metric_type {
        MetricType::COUNTER | MetricType::GAUGE | MetricType::UNTYPED => {
            let value = exact.map(integer).unwrap_or_else(|| match metric_type {
                MetricType::COUNTER => metric.get_counter().value().into(),
                MetricType::GAUGE => metric.get_gauge().value().into(),
                _ => metric.untyped.value().into(),
            });
            object.create_data_property_or_throw(js_string!("value"), value, ctx)?;
        }
        MetricType::HISTOGRAM => {
            let histogram = metric.get_histogram();
            let mut batch = Batch::default();
            let buckets = histogram
                .get_bucket()
                .iter()
                .map(|b| {
                    batch.step(ctx)?;
                    Ok(ObjectInitializer::new(ctx)
                        .property(js_string!("upperBound"), b.upper_bound(), Attribute::all())
                        .property(
                            js_string!("cumulativeCount"),
                            JsBigInt::from(b.cumulative_count()),
                            Attribute::all(),
                        )
                        .build()
                        .into())
                })
                .collect::<JsResult<Vec<JsValue>>>()?;
            object.create_data_property_or_throw(
                js_string!("count"),
                JsBigInt::from(histogram.sample_count()),
                ctx,
            )?;
            object.create_data_property_or_throw(js_string!("sum"), histogram.sample_sum(), ctx)?;
            object.create_data_property_or_throw(
                js_string!("buckets"),
                JsArray::from_iter(buckets, ctx),
                ctx,
            )?;
        }
        MetricType::SUMMARY => {
            let summary = metric.get_summary();
            let mut batch = Batch::default();
            let quantiles = summary
                .get_quantile()
                .iter()
                .map(|q| {
                    batch.step(ctx)?;
                    Ok(ObjectInitializer::new(ctx)
                        .property(js_string!("quantile"), q.quantile(), Attribute::all())
                        .property(js_string!("value"), q.value(), Attribute::all())
                        .build()
                        .into())
                })
                .collect::<JsResult<Vec<JsValue>>>()?;
            object.create_data_property_or_throw(
                js_string!("count"),
                JsBigInt::from(summary.sample_count()),
                ctx,
            )?;
            object.create_data_property_or_throw(js_string!("sum"), summary.sample_sum(), ctx)?;
            object.create_data_property_or_throw(
                js_string!("quantiles"),
                JsArray::from_iter(quantiles, ctx),
                ctx,
            )?;
        }
    }
    Ok(object.into())
}
