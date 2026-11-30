//! The images of the terminal. With kitty images: the upload of an image, its placeholders on the grid with a
//! placement for each new size, and its delete. In another terminal with 24-bit color: half-blocks, `▀` cells with
//! the top pixel in the foreground and the bottom pixel in the background.

use std::io::Cursor;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::imageops::FilterType as ScaleFilter;
use image::{DynamicImage, ImageDecoder, ImageReader, ImageResult, RgbaImage};
use rquickjs::{Ctx, Function, IntoJs, Object, Promise, TypedArray};
use yuke_term::{Color, Rgb, Screen, Style, kitty};

use super::{Frames, cell, whole};
use crate::display::HalfBlocks;
use crate::error::{ErrorClass, throw};

/// The longest side of an image that the terminal gets. The terminal scales the image to its cells, so more pixels cost
/// upload time and memory of the terminal for no gain on a usual screen.
const LONGEST_SIDE: u32 = 1024;

/// The longest side of the copy for half-blocks. A cell shows two pixels, so this covers an image of 256 cells.
const BLOCK_SIDE: u32 = 256;

/// What a terminal gets of a decoded image.
enum Prepared {
    /// The PNG for a terminal with kitty images.
    Png(Vec<u8>),
    /// The pixels for half-blocks.
    Pixels(RgbaImage),
    /// Nothing: no display, or a terminal without 24-bit color.
    Nothing,
}

/// The next kitty image id. The terminal has one set of ids, so all runtimes share them, also a runtime after a reload.
static NEXT_ID: AtomicU32 = AtomicU32::new(1);

/// What `termCreateImage` gives: the id of the image in the terminal, and its size in pixels.
#[derive(IntoJs)]
struct Created {
    id: u32,
    width: u32,
    height: u32,
}

/// Add the functions of the images to `object`, the export object of the native module.
pub(super) fn add<'js>(ctx: &Ctx<'js>, object: &Object<'js>, frames: &Rc<Frames>) -> rquickjs::Result<()> {
    add_lifecycle(ctx, object, frames)?;
    add_drawing(ctx, object, frames)
}

/// Add the create and the delete of an image.
fn add_lifecycle<'js>(ctx: &Ctx<'js>, object: &Object<'js>, frames: &Rc<Frames>) -> rquickjs::Result<()> {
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
                let (png, blocks) = display.as_ref().map_or((false, false), |display| {
                    (display.images, !display.images && display.truecolor)
                });
                let error_ctx = ctx.clone();
                Promise::wrap_future(&ctx, async move {
                    // A decode and an encode take long, so they run on a blocking thread of tokio.
                    let decoded = tokio::task::spawn_blocking(move || decode(&bytes, png, blocks)).await;
                    let (prepared, width, height) = match decoded {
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
                    match (display, prepared) {
                        (Some(display), Prepared::Png(png)) => {
                            let mut out = Vec::new();
                            kitty::upload(&mut out, id, &png);
                            display.write(&out);
                        }
                        (Some(display), Prepared::Pixels(pixels)) => {
                            let blocks = HalfBlocks { pixels, scaled: None };
                            display.frame().blocks.insert(id, blocks);
                        }
                        _ => {}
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
                let mut frame = display.frame();
                frame.placed.remove(&id);
                if frame.blocks.remove(&id).is_none() && display.images {
                    let mut out = Vec::new();
                    kitty::delete(&mut out, id);
                    display.write(&out);
                }
            }
            Ok(())
        })?,
    )?;

    Ok(())
}

/// Add the draw of an image, and what a draw needs to know of the terminal.
fn add_drawing<'js>(ctx: &Ctx<'js>, object: &Object<'js>, frames: &Rc<Frames>) -> rquickjs::Result<()> {
    let set = |name: &str, function: Function<'js>| object.set(name, function);

    let held = Rc::clone(frames);
    set(
        "termImage",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, x: f64, y: f64, id: f64, columns: f64, rows: f64, clip: Vec<f64>| {
                let display = held.display(&ctx)?;
                let mut frame = display.frame();
                if !display.images {
                    let frame = &mut *frame;
                    if let Some(blocks) = image_id(id).and_then(|id| frame.blocks.get_mut(&id)) {
                        write_half_blocks(&mut frame.screen, blocks, x, y, columns, rows, &clip);
                    }
                    return Ok(());
                }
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
            let display = held.display(&ctx)?;
            Ok(display.images || display.truecolor)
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

/// Write `blocks` on `screen` in `columns` × `rows` half-block cells from the cell (`x`, `y`), cut to `clip` as in
/// [`write_image`]. The pixels scale to two for each cell once for each new size.
fn write_half_blocks(
    screen: &mut Screen,
    blocks: &mut HalfBlocks,
    x: f64,
    y: f64,
    columns: f64,
    rows: f64,
    clip: &[f64],
) {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a float cast saturates at the ends of i32, and NaN goes past each grid"
    )]
    let place = |value: f64| if value.is_nan() { i32::MAX } else { value.floor() as i32 };
    let edge = |value: f64| whole(value).map_or(0, |value| u16::try_from(value).unwrap_or(u16::MAX));
    let (Some(columns), Some(rows), [left, top, right, bottom]) = (cell(columns), cell(rows), clip) else {
        return;
    };
    let size = (u32::from(columns), u32::from(rows) * 2);
    let scaled = match &mut blocks.scaled {
        Some(scaled) if scaled.dimensions() == size => scaled,
        other => other.insert(image::imageops::resize(
            &blocks.pixels,
            size.0,
            size.1,
            ScaleFilter::Triangle,
        )),
    };
    let rgb = |pixel: &image::Rgba<u8>| {
        let [red, green, blue, _] = pixel.0;
        Color::Rgb(Rgb { red, green, blue })
    };
    let (column, top_row) = (place(x), place(y));
    let shown = i32::from(edge(*top))..i32::from(edge(*bottom));
    for (row, image_row) in (top_row..).zip(0..u32::from(rows)) {
        if !shown.contains(&row) {
            continue;
        }
        for (at, image_column) in (column..).zip(0..u32::from(columns)) {
            let style = Style {
                fg: rgb(scaled.get_pixel(image_column, image_row * 2)),
                bg: rgb(scaled.get_pixel(image_column, image_row * 2 + 1)),
                ..Style::default()
            };
            screen.text(at, row, "▀", style, edge(*left)..edge(*right));
        }
    }
}

/// The image id of a number from JavaScript: a whole number that fits in 32 bits.
fn image_id(value: f64) -> Option<u32> {
    whole(value).and_then(|value| u32::try_from(value).ok())
}

/// Decode `bytes`, turn the pixels to the orientation of the camera, and scale them to at most [`LONGEST_SIDE`]. Give
/// a PNG with `png`, else a copy of at most [`BLOCK_SIDE`] with `blocks`, and the width and the height.
fn decode(bytes: &[u8], png: bool, blocks: bool) -> ImageResult<(Prepared, u32, u32)> {
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    if image.width().max(image.height()) > LONGEST_SIDE {
        image = image.thumbnail(LONGEST_SIDE, LONGEST_SIDE);
    }
    let (width, height) = (image.width(), image.height());
    let prepared = if png {
        // The fast compression keeps the wait short. The upload of a screenshot gets larger, but it goes only once.
        let mut png = Vec::new();
        image.write_with_encoder(PngEncoder::new_with_quality(
            &mut png,
            CompressionType::Fast,
            FilterType::Adaptive,
        ))?;
        Prepared::Png(png)
    } else if blocks {
        if width.max(height) > BLOCK_SIDE {
            image = image.thumbnail(BLOCK_SIDE, BLOCK_SIDE);
        }
        Prepared::Pixels(image.into_rgba8())
    } else {
        Prepared::Nothing
    };
    Ok((prepared, width, height))
}
