use boa_engine::{
    Context, JsBigInt, JsData, JsNativeError, JsResult, JsValue, NativeFunction, js_string,
    object::{ObjectInitializer, builtins::JsUint8Array},
    property::Attribute,
};
use boa_gc::{Finalize, Trace};
use signal::stream::StreamBlock;
use signal_processor_abi::*;
use std::sync::Arc;

#[derive(Trace, Finalize, JsData)]
struct Block(#[unsafe_ignore_trace] Arc<StreamBlock>);

pub(crate) fn snapshot(value: &JsValue) -> Option<Arc<StreamBlock>> {
    value
        .as_object()?
        .downcast_ref::<Block>()
        .map(|b| b.0.clone())
}

fn to_bytes(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let block = snapshot(this)
        .ok_or_else(|| JsNativeError::typ().with_message("expected a stream block"))?;
    Ok(JsUint8Array::from_iter(block.bytes().iter().copied(), ctx)?.into())
}

pub(crate) fn wrap(block: Arc<StreamBlock>, ctx: &mut Context) -> JsValue {
    if ctx.get_data::<super::HoldsStreamBlocks>().is_none() {
        ctx.insert_data(super::HoldsStreamBlocks);
    }
    let info = block.info();
    let mode = info.mode;
    let format = match mode.format {
        SPORE_FMT_CS8 => "CS8",
        SPORE_FMT_CU8 => "CU8",
        SPORE_FMT_CS16 => "CS16",
        SPORE_FMT_CF32 => "CF32",
        SPORE_FMT_F32 => "F32",
        SPORE_FMT_S16 => "S16",
        _ => unreachable!("validated sample mode"),
    };
    let attr = Attribute::ENUMERABLE;
    let mut object = ObjectInitializer::with_native_data(Block(block), ctx);
    object
        .property(js_string!("format"), js_string!(format), attr)
        .property(js_string!("channels"), mode.channels, attr)
        .property(js_string!("sampleRateHz"), mode.sample_rate_hz, attr)
        .property(js_string!("frames"), JsBigInt::from(info.frames), attr)
        .property(
            js_string!("generation"),
            JsBigInt::from(info.generation),
            attr,
        )
        .property(js_string!("position"), JsBigInt::from(info.position), attr)
        .property(
            js_string!("discontinuity"),
            info.flags & SPORE_DISCONTINUITY != 0,
            attr,
        )
        .function(
            NativeFunction::from_fn_ptr(to_bytes),
            js_string!("toUint8Array"),
            0,
        );
    if mode.scale == SPORE_SCALE_EXACT {
        object
            .property(js_string!("zeroCode"), mode.zero_code, attr)
            .property(js_string!("fullScale"), mode.full_scale, attr);
    }
    if info.flags & SPORE_HAS_CENTER_HZ != 0 {
        object.property(js_string!("centerHz"), info.center_hz, attr);
    }
    if info.flags & SPORE_HAS_TIME_NS != 0 {
        object.property(js_string!("timeNs"), JsBigInt::from(info.time_ns), attr);
    }
    if info.flags & SPORE_HAS_LOST_FRAMES != 0 {
        object.property(
            js_string!("lostFrames"),
            JsBigInt::from(info.lost_frames),
            attr,
        );
    }
    object.build().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Field, Fields};
    use boa_engine::Source;
    use signal::stream::BlockPool;

    #[test]
    fn js_forwards_the_native_block_and_copies_only_on_request() -> JsResult<()> {
        let mode = SporeMode {
            format: SPORE_FMT_CS8,
            channels: 1,
            sample_rate_hz: 128.,
            layout: SPORE_LAYOUT_INTERLEAVED,
            scale: SPORE_SCALE_EXACT,
            zero_code: 0.,
            full_scale: 128.,
        };
        let pool = BlockPool::new(mode, 2, 1).unwrap();
        let mut write = pool.acquire().unwrap();
        write.bytes_mut()[..2].copy_from_slice(&[42, 255]);
        let block = Arc::new(
            write
                .finish(SporeBlockInfo {
                    mode,
                    frames: 1,
                    position: 9_007_199_254_740_997,
                    generation: 3,
                    flags: SPORE_HAS_CENTER_HZ | SPORE_HAS_TIME_NS,
                    center_hz: 433_500_000.,
                    time_ns: -1,
                    lost_frames: 0,
                })
                .map_err(|(_, s)| s)
                .unwrap(),
        );
        let ctx = &mut Context::default();
        super::super::register(ctx)?;
        let fields = Arc::new(Fields::from([(
            "block".encode_utf16().collect(),
            Field::Block(block.clone()),
        )]));
        let m = super::super::received(fields, ctx);
        ctx.register_global_property(js_string!("m"), m, Attribute::empty())?;
        let forwarded = ctx.eval(Source::from_bytes(r#"
            const b = m.getField("block");
            if (b.position !== 9007199254740997n || b.frames !== 1n || b.generation !== 3n ||
                b.format !== "CS8" || b.fullScale !== 128 || b.centerHz !== 433500000 ||
                b.timeNs !== -1n || b.lostFrames !== undefined || Reflect.set(b,"frames",0)) throw Error("metadata");
            b.toUint8Array().fill(0);
            if (b.toUint8Array().join() !== "42,255") throw Error("samples changed");
            Message.builder().setField("copy",b).build().getField("copy")
        "#))?;
        assert!(Arc::ptr_eq(&block, &snapshot(&forwarded).unwrap()));
        Ok(())
    }
}
