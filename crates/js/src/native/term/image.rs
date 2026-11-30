//! The kitty images of the terminal: the decode and the upload of an image, its delete, and its placeholders on the
//! grid with a placement for each new size.

use std::io::Cursor;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{DynamicImage, ImageDecoder, ImageReader, ImageResult};
use rquickjs::{Ctx, Function, IntoJs, Object, Promise, TypedArray};
use yuke_term::{Screen, kitty};

use super::{Frames, cell, whole};
use crate::error::{ErrorClass, throw};

/// The longest side of an image that the terminal gets. The terminal scales the image to its cells, so more pixels cost
/// upload time and memory of the terminal for no gain on a usual screen.
const LONGEST_SIDE: u32 = 1024;

/// The next kitty image id. The terminal has one set of ids, so all runtimes share them, also a runtime after a reload.
static NEXT_ID: AtomicU32 = AtomicU32::new(1);

/// What `termCreateImage` gives: the id of the image in the terminal, and its size in pixels.
#[derive(IntoJs)]
struct Created {
    id: u32,
    width: u32,
    height: u32,
}

/// Add the functions of the kitty images to `object`, the export object of the native module.
pub(super) fn add<'js>(ctx: &Ctx<'js>, object: &Object<'js>, frames: &Rc<Frames>) -> rquickjs::Result<()> {
    let set = |name: &str, function: Function<'js>| object.set(name, function);

    let held = Rc::clone(frames);
    set(
        "termCreateImage",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, bytes: TypedArray<'js, u8>| -> rquickjs::Result<Promise<'js>> {
                let bytes = crate::bytes::copy(&bytes)?;
                let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
                // Without a display, as in a test of frames, the image only decodes.
                let display = held.interface.as_ref().map(|interface| Arc::clone(&interface.display));
                let error_ctx = ctx.clone();
                Promise::wrap_future(&ctx, async move {
                    // A decode and an encode take long, so they run on a blocking thread of tokio.
                    let decoded = tokio::task::spawn_blocking(move || decode(&bytes)).await;
                    let (png, width, height) = match decoded {
                        Ok(Ok(decoded)) => decoded,
                        Ok(Err(error)) => {
                            let text = format!("the image does not decode: {error}");
                            return Err(throw(&error_ctx, ErrorClass::Error, &text));
                        }
                        Err(error) => {
                            let text = format!("the image work failed: {error}");
                            return Err(throw(&error_ctx, ErrorClass::Error, &text));
                        }
                    };
                    if let Some(display) = display.filter(|display| display.images) {
                        let mut out = Vec::new();
                        kitty::upload(&mut out, id, &png);
                        display.write(&out);
                    }
                    Ok(Created { id, width, height })
                })
            },
        )?,
    )?;

    let held = Rc::clone(frames);
    set(
        "termDeleteImage",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: f64| -> rquickjs::Result<()> {
            let display = held.display(&ctx)?;
            if let Some(id) = image_id(id) {
                display.frame().placed.remove(&id);
                let mut out = Vec::new();
                kitty::delete(&mut out, id);
                display.write(&out);
            }
            Ok(())
        })?,
    )?;

    let held = Rc::clone(frames);
    set(
        "termImage",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, x: f64, y: f64, id: f64, columns: f64, rows: f64, clip: Vec<f64>| {
                let display = held.display(&ctx)?;
                if !display.images {
                    return Ok(());
                }
                let mut frame = display.frame();
                // A placement goes for each new size, before the frame that shows it.
                if let (Some(id), Some(columns), Some(rows)) = (image_id(id), cell(columns), cell(rows))
                    && frame.placed.insert(id, (columns, rows)) != Some((columns, rows))
                {
                    let mut out = Vec::new();
                    kitty::place(&mut out, id, columns, rows);
                    display.write(&out);
                }
                write_image(&mut frame.screen, x, y, id, columns, rows, &clip);
                rquickjs::Result::Ok(())
            },
        )?,
    )?;

    let held = Rc::clone(frames);
    set(
        "termImages",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>| -> rquickjs::Result<bool> {
            Ok(held.display(&ctx)?.images)
        })?,
    )?;

    let held = Rc::clone(frames);
    set(
        "termCellPixels",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>| -> rquickjs::Result<Option<Vec<u16>>> {
                let pixels = held.display(&ctx)?.frame().cell_pixels;
                Ok(pixels.map(|pixels| vec![pixels.width, pixels.height]))
            },
        )?,
    )
}

/// Write the image `id` on `screen` in `columns` × `rows` placeholder cells from the cell (`x`, `y`). Only the cells of
/// `clip`, `[left, top, right, bottom]`, show: a row from `top` to before `bottom`, a column from `left` to before
/// `right`. A number that is no cell draws nothing.
pub(super) fn write_image(screen: &mut Screen, x: f64, y: f64, id: f64, columns: f64, rows: f64, clip: &[f64]) {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a float cast saturates at the ends of i32, and NaN goes past each grid"
    )]
    let place = |value: f64| if value.is_nan() { i32::MAX } else { value.floor() as i32 };
    let edge = |value: f64| whole(value).map_or(0, |value| u16::try_from(value).unwrap_or(u16::MAX));
    let (Some(id), Some(columns), Some(rows), [left, top, right, bottom]) =
        (image_id(id), cell(columns), cell(rows), clip)
    else {
        return;
    };
    let (column, top_row) = (place(x), place(y));
    let shown = i32::from(edge(*top))..i32::from(edge(*bottom));
    for (row, image_row) in (top_row..).zip(0..rows) {
        if shown.contains(&row) {
            screen.image(column, row, id, image_row, columns, edge(*left)..edge(*right));
        }
    }
}

/// The image id of a number from JavaScript: a whole number that fits in 32 bits.
fn image_id(value: f64) -> Option<u32> {
    whole(value).and_then(|value| u32::try_from(value).ok())
}

/// Decode `bytes`, turn the pixels to the orientation of the camera, scale them to at most [`LONGEST_SIDE`], and
/// encode them as a PNG. Give the PNG and its width and height.
fn decode(bytes: &[u8]) -> ImageResult<(Vec<u8>, u32, u32)> {
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    if image.width().max(image.height()) > LONGEST_SIDE {
        image = image.thumbnail(LONGEST_SIDE, LONGEST_SIDE);
    }
    // The fast compression keeps the wait short. The upload of a screenshot gets larger, but it goes only once.
    let mut png = Vec::new();
    image.write_with_encoder(PngEncoder::new_with_quality(
        &mut png,
        CompressionType::Fast,
        FilterType::Adaptive,
    ))?;
    Ok((png, image.width(), image.height()))
}
