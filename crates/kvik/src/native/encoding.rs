//! The UTF-8 functions of the native module for `TextEncoder` and `TextDecoder`. The text that reaches them is well
//! formed: `TextEncoder` replaces each lone surrogate first.

use rquickjs::{Ctx, Function, IntoJs, Object, TypedArray};

use crate::bytes::decode;
use crate::error::{ErrorClass, throw};

/// Add `encodeText` and `decodeText` to `object`, the export object of the native module.
pub(super) fn add<'js>(ctx: &Ctx<'js>, object: &Object<'js>) -> rquickjs::Result<()> {
    object.set(
        "encodeText",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, text: String| {
            TypedArray::<u8>::new(ctx, text.into_bytes())
        })?,
    )?;
    object.set(
        "decodeText",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, bytes: TypedArray<'js, u8>, fatal: bool, stream: bool| {
                let bytes = crate::bytes::copy(&bytes)?;
                let Some((text, rest)) = decode(&bytes, fatal, stream) else {
                    return Err(throw(&ctx, ErrorClass::TypeError, "the bytes are not valid UTF-8"));
                };
                Ok(Decoded { text, rest })
            },
        )?,
    )?;
    Ok(())
}

/// What `decodeText` gives: the text, and the bytes of an incomplete character at the end of a stream.
#[derive(IntoJs)]
struct Decoded {
    text: String,
    rest: usize,
}
