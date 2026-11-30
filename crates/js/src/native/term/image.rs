//! The images of the terminal. A new image reads only the size in its header, and its first draw decodes it, so only
//! the images that a frame shows cost a decode. With kitty images: the upload, the placeholders with a placement for
//! each new size, and the delete. In another terminal with 24-bit color: half-blocks, `▀` cells with the top pixel in
//! the foreground and the bottom pixel in the background.

use std::io::Cursor;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::imageops::FilterType as ScaleFilter;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageReader, ImageResult, Rgba};
use rquickjs::{Ctx, Function, IntoJs, Object, Promise, TypedArray};
use yuke_term::{Color, Rgb, Screen, Style, kitty};

use super::{Frames, cell, edge, position, whole};
use crate::display::{Display, DisplayInput, HalfBlocks, Image, ImageMode, lock};
use crate::error::{ErrorClass, throw};

/// The longest side of an image that the terminal gets, as in Codex. The terminal scales the image to its cells, so more
/// pixels cost upload time and memory of the terminal for no gain on a usual screen.
const LONGEST_SIDE: u32 = 768;

/// The longest side of the copy for half-blocks. A cell shows two pixels, so this covers an image of 256 cells.
const BLOCK_SIDE: u32 = 256;

/// One decode at a time. A session can open with many images, and a decode of each at once holds a full bitmap of each
/// at once: 30 screenshots took 230 MB, which the allocator then keeps.
static DECODE: Mutex<()> = Mutex::new(());

/// The next kitty image id. The terminal has one set of ids, so all runtimes share them, also a runtime after a reload.
static NEXT_ID: AtomicU32 = AtomicU32::new(1);

/// What `termCreateImage` gives: the id of the image, and its size in pixels.
#[derive(IntoJs)]
struct Created {
    id: u32,
    width: u32,
    height: u32,
}

/// Add the functions of the images to `object`, the export object of the native module.
pub(super) fn add<'js>(ctx: &Ctx<'js>, object: &Object<'js>, frames: &Rc<Frames>) -> rquickjs::Result<()> {
    let held = Rc::clone(frames);
    object.set(
        "termCreateImage",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, bytes: TypedArray<'js, u8>| -> rquickjs::Result<Promise<'js>> {
                let bytes = crate::bytes::copy(&bytes)?;
                let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
                // Without a display, as in a test of frames, the image only reads its size.
                let display = held.interface.as_ref().map(|interface| Arc::clone(&interface.display));
                let error_ctx = ctx.clone();
                Promise::wrap_future(&ctx, async move {
                    let read = tokio::task::spawn_blocking(move || match size(&bytes) {
                        Ok((width, height)) => Ok((bytes, width, height)),
                        Err(error) => Err(error.to_string()),
                    })
                    .await;
                    let text = |error| format!("the image does not decode: {error}");
                    let (bytes, width, height) = read
                        .map_err(|error| error.to_string())
                        .and_then(|read| read)
                        .map_err(|error| throw(&error_ctx, ErrorClass::Error, &text(error)))?;
                    if let Some(display) = display.filter(|display| display.image_mode != ImageMode::None) {
                        lock(&display.images).insert(id, Image::Waiting(bytes));
                    }
                    rquickjs::Result::Ok(Created { id, width, height })
                })
            },
        )?,
    )?;

    let held = Rc::clone(frames);
    object.set(
        "termDeleteImage",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: f64| -> rquickjs::Result<()> {
            let display = held.display(&ctx)?;
            let Some(id) = image_id(id) else {
                return Ok(());
            };
            let removed = lock(&display.images).remove(&id);
            if matches!(removed, Some(Image::Kitty { .. })) {
                let mut out = Vec::new();
                kitty::delete(&mut out, id);
                display.write(&out);
            }
            Ok(())
        })?,
    )?;

    let held = Rc::clone(frames);
    object.set(
        "termImage",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>,
                  x: f64,
                  y: f64,
                  id: f64,
                  columns: f64,
                  rows: f64,
                  clip: Vec<f64>|
                  -> rquickjs::Result<()> {
                let display = held.display(&ctx)?;
                let (Some(id), Some(area)) = (image_id(id), Area::of(x, y, columns, rows, &clip)) else {
                    return Ok(());
                };
                draw(display, id, &area);
                Ok(())
            },
        )?,
    )?;

    let held = Rc::clone(frames);
    object.set(
        "termImages",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>| -> rquickjs::Result<bool> {
            Ok(held.display(&ctx)?.image_mode != ImageMode::None)
        })?,
    )?;

    let held = Rc::clone(frames);
    object.set(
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

/// Draw the image `id` in `area` of the next frame of `display`. The first draw of an image starts its decode, and the
/// frame after the decode shows it.
fn draw(display: &Arc<Display>, id: u32, area: &Area) {
    let mut images = lock(&display.images);
    let Some(image) = images.get_mut(&id) else {
        return;
    };
    match image {
        Image::Waiting(bytes) => {
            let bytes = std::mem::take(bytes);
            *image = Image::Decoding;
            let (display, mode) = (Arc::clone(display), display.image_mode);
            tokio::task::spawn_blocking(move || decoded(&display, id, &bytes, mode));
        }
        Image::Decoding | Image::Failed => {}
        Image::Kitty { placed, .. } => {
            // A placement goes for each new size, before the frame that shows it. The write comes after the lock, so a
            // hold of the output never waits for this lock.
            let size = (area.columns, area.rows);
            let new_size = placed.replace(size) != Some(size);
            drop(images);
            if new_size {
                let mut out = Vec::new();
                kitty::place(&mut out, id, area.columns, area.rows);
                display.write(&out);
            }
            write_image(&mut display.frame().screen, id, area);
        }
        Image::HalfBlocks(blocks) => write_half_blocks(&mut display.frame().screen, blocks, area),
    }
}

/// Decode the image `id` from `bytes` for a terminal of `mode`, one decode at a time, and ask `display` for a frame that
/// shows it. A kitty image goes to the terminal before a draw can place it. An image that a close removed meanwhile
/// stays removed, also in the terminal.
fn decoded(display: &Display, id: u32, bytes: &[u8], mode: ImageMode) {
    let image = {
        let _one = DECODE.lock().unwrap_or_else(PoisonError::into_inner);
        decode(bytes, mode).unwrap_or(Image::Failed)
    };
    let kitty = matches!(image, Image::Kitty { .. });
    if let Image::Kitty { png, .. } = &image {
        let mut out = Vec::new();
        kitty::upload(&mut out, id, png);
        display.write(&out);
    }
    // The lock ends with the statement, so no write waits for it.
    let kept = match lock(&display.images).get_mut(&id) {
        Some(entry) => {
            *entry = image;
            true
        }
        None => false,
    };
    if kept {
        display.send(DisplayInput::Redraw);
    } else if kitty {
        let mut out = Vec::new();
        kitty::delete(&mut out, id);
        display.write(&out);
    }
}

/// The cells of an image on the grid: `columns` × `rows` from (`column`, `row`), and the cells that show.
pub(super) struct Area {
    column: i32,
    row: i32,
    columns: u16,
    rows: u16,
    clip_columns: std::ops::Range<u16>,
    clip_rows: std::ops::Range<i32>,
}

impl Area {
    /// The area of `columns` × `rows` cells from the cell (`x`, `y`) of JavaScript, cut to `clip`, `[left, top, right,
    /// bottom]`: a row from `top` to before `bottom`, a column from `left` to before `right`. A number that is no cell
    /// gives `None`.
    pub(super) fn of(x: f64, y: f64, columns: f64, rows: f64, clip: &[f64]) -> Option<Self> {
        let (Some(columns), Some(rows), [left, top, right, bottom]) = (cell(columns), cell(rows), clip) else {
            return None;
        };
        Some(Self {
            column: position(x),
            row: position(y),
            columns,
            rows,
            clip_columns: edge(*left)..edge(*right),
            clip_rows: i32::from(edge(*top))..i32::from(edge(*bottom)),
        })
    }

    /// Each row of the image that the clip shows: the row on the grid, and the row in the image.
    fn shown_rows(&self) -> impl Iterator<Item = (i32, u16)> + '_ {
        (self.row..)
            .zip(0..self.rows)
            .filter(|(row, _)| self.clip_rows.contains(row))
    }
}

/// Write the kitty image `id` on `screen` as placeholder cells in `area`.
pub(super) fn write_image(screen: &mut Screen, id: u32, area: &Area) {
    for (row, image_row) in area.shown_rows() {
        screen.image(area.column, row, id, image_row, area.columns, area.clip_columns.clone());
    }
}

/// Write `blocks` on `screen` as half-block cells in `area`. The pixels scale to two for each cell once for each new
/// size.
fn write_half_blocks(screen: &mut Screen, blocks: &mut HalfBlocks, area: &Area) {
    let size = (u32::from(area.columns), u32::from(area.rows) * 2);
    let scaled = match &mut blocks.scaled {
        Some(scaled) if scaled.dimensions() == size => scaled,
        other => other.insert(image::imageops::resize(
            &blocks.pixels,
            size.0,
            size.1,
            ScaleFilter::Triangle,
        )),
    };
    let rgb = |pixel: &Rgba<u8>| {
        let [red, green, blue, _] = pixel.0;
        Color::Rgb(Rgb { red, green, blue })
    };
    for (row, image_row) in area.shown_rows() {
        let top = u32::from(image_row) * 2;
        for (at, image_column) in (area.column..).zip(0..size.0) {
            let style = Style {
                fg: rgb(scaled.get_pixel(image_column, top)),
                bg: rgb(scaled.get_pixel(image_column, top + 1)),
                ..Style::default()
            };
            screen.text(at, row, "▀", style, area.clip_columns.clone());
        }
    }
}

/// The image id of a number from JavaScript: a whole number that fits in 32 bits.
pub(super) fn image_id(value: f64) -> Option<u32> {
    whole(value).and_then(|value| u32::try_from(value).ok())
}

/// The width and the height of the image `bytes` from its header, as its orientation turns it. No pixel decodes.
fn size(bytes: &[u8]) -> ImageResult<(u32, u32)> {
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()?;
    let (width, height) = decoder.dimensions();
    let turned = matches!(
        decoder.orientation()?,
        Orientation::Rotate90 | Orientation::Rotate270 | Orientation::Rotate90FlipH | Orientation::Rotate270FlipH
    );
    Ok(if turned { (height, width) } else { (width, height) })
}

/// Decode `bytes`, turn the pixels to the orientation of the camera, and scale them to at most [`LONGEST_SIDE`]. Give
/// what a terminal of `mode` keeps: a PNG for kitty, or a copy of at most [`BLOCK_SIDE`] for half-blocks.
fn decode(bytes: &[u8], mode: ImageMode) -> ImageResult<Image> {
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(match mode {
        ImageMode::Kitty => {
            if image.width().max(image.height()) > LONGEST_SIDE {
                image = image.thumbnail(LONGEST_SIDE, LONGEST_SIDE);
            }
            // The fast compression keeps the wait short. The upload of a screenshot gets larger, but it goes once.
            let mut png = Vec::new();
            image.write_with_encoder(PngEncoder::new_with_quality(
                &mut png,
                CompressionType::Fast,
                FilterType::Adaptive,
            ))?;
            Image::Kitty { png, placed: None }
        }
        ImageMode::HalfBlocks | ImageMode::None => {
            if image.width().max(image.height()) > BLOCK_SIDE {
                image = image.thumbnail(BLOCK_SIDE, BLOCK_SIDE);
            }
            Image::HalfBlocks(HalfBlocks {
                pixels: image.into_rgba8(),
                scaled: None,
            })
        }
    })
}

#[cfg(test)]
mod tests;
