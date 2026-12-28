use super::*;
use crate::metrics::family::{Integer, Snapshot};
use prometheus::{
    core::Desc,
    proto::{self, MetricType},
};
use std::collections::BTreeSet;

pub(super) fn descriptor(o: &JsObject, name: String, ctx: &mut Context) -> JsResult<Desc> {
    let help = string(&o.get(js_string!("help"), ctx)?)?;
    let names = o.get(js_string!("labelNames"), ctx)?;
    let names: Vec<_> = if names.is_undefined() {
        Vec::new()
    } else {
        array(&names, ctx)?
            .iter()
            .map(string)
            .collect::<JsResult<_>>()?
    };
    let constants = constants(o, ctx)?;
    check_labels(names.iter().chain(constants.keys()).map(String::as_str))?;
    Desc::new(name, help, names, constants.into_iter().collect())
        .map_err(|e| error("descriptor", e))
}

fn check_labels<'a>(labels: impl Iterator<Item = &'a str>) -> JsResult<()> {
    let mut seen = BTreeSet::new();
    for label in labels {
        if label.starts_with("__") || !seen.insert(label) {
            return Err(invalid(format!("reserved or duplicate label '{label}'")));
        }
    }
    Ok(())
}

pub(super) fn parse(value: &JsValue, ctx: &mut Context) -> JsResult<Vec<Snapshot>> {
    let mut result = Vec::new();
    let mut batch = Batch::default();
    let mut names = BTreeSet::new();
    for family in array(value, ctx)? {
        batch.step(ctx)?;
        let o = options_object(&family)?;
        let name = string(&o.get(js_string!("name"), ctx)?)?;
        let help = string(&o.get(js_string!("help"), ctx)?)?;
        if !names.insert(name.clone()) {
            return Err(invalid("duplicate metric family"));
        }
        Desc::new(name.clone(), help.clone(), vec![], HashMap::new())
            .map_err(|e| error("family", e))?;
        let kind = match string(&o.get(js_string!("type"), ctx)?)?.as_str() {
            "counter" => MetricType::COUNTER,
            "gauge" => MetricType::GAUGE,
            "untyped" => MetricType::UNTYPED,
            "histogram" => MetricType::HISTOGRAM,
            "summary" => MetricType::SUMMARY,
            _ => return Err(invalid("unknown metric type")),
        };
        let mut samples = Vec::new();
        let mut series = BTreeSet::new();
        for row in array(&o.get(js_string!("metrics"), ctx)?, ctx)? {
            batch.step(ctx)?;
            let row = options_object(&row)?;
            let l = row.get(js_string!("labels"), ctx)?;
            let labels = if l.is_undefined() {
                BTreeMap::new()
            } else {
                strings(&l, ctx)?
            };
            check_labels(labels.keys().map(String::as_str))?;
            if !series.insert(labels.clone()) {
                return Err(invalid("duplicate sample labels"));
            }
            if (kind == MetricType::HISTOGRAM && labels.contains_key("le"))
                || (kind == MetricType::SUMMARY && labels.contains_key("quantile"))
            {
                return Err(invalid("reserved sample label"));
            }
            Desc::new(
                name.clone(),
                help.clone(),
                labels.keys().cloned().collect(),
                HashMap::new(),
            )
            .map_err(|e| error("sample", e))?;
            let mut metric = proto::Metric::new();
            for (name, value) in labels {
                let mut pair = proto::LabelPair::new();
                pair.set_name(name);
                pair.set_value(value);
                metric.label.push(pair);
            }
            let ts = row.get(js_string!("timestampMs"), ctx)?;
            if !ts.is_undefined() {
                metric.set_timestamp_ms(handle::signed(&ts)?);
            }
            let mut exact = None;
            if matches!(
                kind,
                MetricType::COUNTER | MetricType::GAUGE | MetricType::UNTYPED
            ) {
                let value = row.get(js_string!("value"), ctx)?;
                let n = if value.is_bigint() {
                    if let Ok(n) = handle::unsigned(&value) {
                        exact = Some(Integer::Unsigned(n));
                        n as f64
                    } else {
                        let n = handle::signed(&value)?;
                        exact = Some(Integer::Signed(n));
                        n as f64
                    }
                } else {
                    handle::number(&value)?
                };
                match kind {
                    MetricType::COUNTER => {
                        if n < 0.0 {
                            return Err(range("negative counter"));
                        }
                        metric.counter.mut_or_insert_default().set_value(n);
                    }
                    MetricType::GAUGE => metric.gauge.mut_or_insert_default().set_value(n),
                    _ => metric.untyped.mut_or_insert_default().set_value(n),
                }
            } else {
                let count = handle::unsigned(&row.get(js_string!("count"), ctx)?)?;
                let sum = handle::number(&row.get(js_string!("sum"), ctx)?)?;
                if kind == MetricType::HISTOGRAM {
                    let h = metric.histogram.mut_or_insert_default();
                    h.set_sample_sum(sum);
                    h.set_sample_count(count);
                    let mut last = None;
                    let mut previous_count = 0;
                    for v in array(&row.get(js_string!("buckets"), ctx)?, ctx)? {
                        batch.step(ctx)?;
                        let b = options_object(&v)?;
                        let bound = handle::number(&b.get(js_string!("upperBound"), ctx)?)?;
                        let cumulative =
                            handle::unsigned(&b.get(js_string!("cumulativeCount"), ctx)?)?;
                        if bound.is_nan()
                            || last.is_some_and(|v| bound <= v)
                            || cumulative < previous_count
                            || cumulative > count
                            || (bound == f64::INFINITY && cumulative != count)
                        {
                            return Err(range("invalid cumulative histogram bucket"));
                        }
                        let mut b = proto::Bucket::new();
                        b.set_upper_bound(bound);
                        b.set_cumulative_count(cumulative);
                        h.bucket.push(b);
                        last = Some(bound);
                        previous_count = cumulative;
                    }
                } else {
                    let s = metric.summary.mut_or_insert_default();
                    s.set_sample_sum(sum);
                    s.set_sample_count(count);
                    let mut last = None;
                    for v in array(&row.get(js_string!("quantiles"), ctx)?, ctx)? {
                        batch.step(ctx)?;
                        let q = options_object(&v)?;
                        let rank = handle::number(&q.get(js_string!("quantile"), ctx)?)?;
                        if !(0.0..=1.0).contains(&rank) || last.is_some_and(|v| rank <= v) {
                            return Err(range("invalid summary quantile"));
                        }
                        let value = handle::number(&q.get(js_string!("value"), ctx)?)?;
                        let mut q = proto::Quantile::new();
                        q.set_quantile(rank);
                        q.set_value(value);
                        s.quantile.push(q);
                        last = Some(rank);
                    }
                }
            }
            samples.push((metric, exact));
        }
        if samples.is_empty() {
            return Err(invalid("metric family has no samples"));
        }
        result.push(Snapshot {
            name,
            help,
            kind,
            samples,
        });
    }
    Ok(result)
}

pub(super) fn validate(families: &[Snapshot], descs: &[Desc], ctx: &Context) -> JsResult<()> {
    let mut batch = Batch::default();
    for f in families {
        'sample: for (m, _) in &f.samples {
            for d in descs {
                batch.step(ctx)?;
                if d.fq_name == f.name
                    && d.help == f.help
                    && m.label.len() == d.variable_labels.len() + d.const_label_pairs.len()
                    && d.const_label_pairs.iter().all(|c| m.label.contains(c))
                    && d.variable_labels
                        .iter()
                        .all(|v| m.label.iter().any(|p| p.name() == v))
                {
                    continue 'sample;
                }
            }
            return Err(invalid(format!(
                "sample does not match a declared descriptor for '{}'",
                f.name
            )));
        }
    }
    Ok(())
}
