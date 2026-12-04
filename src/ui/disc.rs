//! A site's circle: its color with its initials, an emoji, or a picture,
//! drawn once into a texture at the display's scale.
//!
//! Drawn here rather than by a label for two reasons. A label centres the
//! text's logical box, and a glyph's ink rarely fills that box evenly: a
//! lone "J" or "T" drifts and pairs lean. Centring the ink puts every
//! letter in the middle. And an emoji drawn by a label keeps the color
//! emoji font in Pango's and cairo's caches for as long as the label is on
//! screen; drawn once into a texture, the circle holds only its pixels, and
//! [`crate::ui::emoji::release`] can let the font go.

use std::cell::RefCell;
use std::collections::HashMap;

use gtk::prelude::*;
use gtk::{cairo, gdk, gdk_pixbuf, glib, pango};

/// What fills the circle.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Face {
    Initials(String),
    Emoji(String),
    /// A picture file, already cropped square (see [`store_picture`]).
    Picture(std::path::PathBuf),
}

impl Face {
    /// The face a site shows: its picture, else its emoji, else its initials.
    pub fn of(site: &crate::sites::Site) -> Face {
        if !site.picture.is_empty() && std::path::Path::new(&site.picture).is_file() {
            Face::Picture(site.picture.clone().into())
        } else if !site.emoji.is_empty() {
            Face::Emoji(site.emoji.clone())
        } else {
            Face::Initials(site.initials())
        }
    }
}

type Key = (Face, String, i32, i32, bool);

thread_local! {
    /// Circles already drawn, so a rail rebuilt on every connection change
    /// does not draw (or measure a glyph) again.
    static CACHE: RefCell<HashMap<Key, gdk::Texture>> = RefCell::new(HashMap::new());
}

/// The largest scale any monitor has, rounded up: the texture is drawn at
/// that many pixels per point, so it stays sharp wherever the window goes.
fn display_scale() -> i32 {
    let Some(display) = gdk::Display::default() else { return 1 };
    let monitors = display.monitors();
    let mut scale = 1.0f64;
    for i in 0..monitors.n_items() {
        if let Some(m) = monitors.item(i).and_downcast::<gdk::Monitor>() {
            scale = scale.max(m.scale());
        }
    }
    scale.ceil().max(1.0) as i32
}

/// A circle `size` points across, `ring` marking a connection not saved yet.
pub fn picture(face: &Face, color: &str, size: i32, ring: bool) -> gtk::Image {
    let texture = texture(face, color, size, ring);
    // An image sized in points: the texture's own size is in device
    // pixels, twice or more the circle on a high-resolution display.
    let img = gtk::Image::from_paintable(Some(&texture));
    img.set_pixel_size(size);
    img.set_halign(gtk::Align::Center);
    img.set_valign(gtk::Align::Center);
    img.add_css_class("site-disc");
    img
}

pub fn texture(face: &Face, color: &str, size: i32, ring: bool) -> gdk::Texture {
    let scale = display_scale();
    let key: Key = (face.clone(), color.to_string(), size, scale, ring);
    if let Some(t) = CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return t;
    }
    let t = draw(face, color, size, scale, ring);
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        // Old colors and names pile up as sites are edited: keep it small.
        if c.len() > 256 {
            c.clear();
        }
        c.insert(key, t.clone());
    });
    t
}

fn rgba(color: &str) -> gdk::RGBA {
    gdk::RGBA::parse(color).unwrap_or_else(|_| gdk::RGBA::parse(crate::sites::PALETTE[0]).expect("a valid color"))
}

/// The initials' color on a circle of `bg`: white, or near black on a
/// light custom color where white would not read.
fn ink_on(bg: &gdk::RGBA) -> gdk::RGBA {
    let lin = |c: f32| {
        let c = f64::from(c);
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    let luminance = 0.2126 * lin(bg.red()) + 0.7152 * lin(bg.green()) + 0.0722 * lin(bg.blue());
    // Well past the point where black would win on contrast alone: GNOME
    // sets white on its own palette (up to about 0.3), and only a truly
    // light color takes dark initials.
    if luminance > 0.4 {
        gdk::RGBA::new(0.0, 0.0, 0.0, 0.8)
    } else {
        gdk::RGBA::WHITE
    }
}

fn draw(face: &Face, color: &str, size: i32, scale: i32, ring: bool) -> gdk::Texture {
    let px = size * scale;
    let Ok(surface) = cairo::ImageSurface::create(cairo::Format::ARgb32, px, px) else {
        return empty();
    };
    if let Ok(cr) = cairo::Context::new(&surface) {
        let r = f64::from(px) / 2.0;
        cr.arc(r, r, r, 0.0, std::f64::consts::TAU);
        cr.close_path();
        let bg = rgba(color);
        match face {
            Face::Picture(path) => {
                cr.save().ok();
                cr.clip();
                if let Ok(pb) = gdk_pixbuf::Pixbuf::from_file_at_scale(path, px, px, false) {
                    cr.set_source_pixbuf(&pb, 0.0, 0.0);
                    let _ = cr.paint();
                }
                cr.restore().ok();
            }
            _ if ring => {
                // A Quick Connect site: a ring in its color, the face inside.
                cr.set_source_rgba(f64::from(bg.red()), f64::from(bg.green()), f64::from(bg.blue()), 1.0);
                let w = 2.0 * f64::from(scale);
                cr.new_path();
                cr.arc(r, r, r - w / 2.0, 0.0, std::f64::consts::TAU);
                cr.set_line_width(w);
                let _ = cr.stroke();
            }
            _ => {
                cr.set_source_rgba(f64::from(bg.red()), f64::from(bg.green()), f64::from(bg.blue()), 1.0);
                let _ = cr.fill();
            }
        }
        match face {
            Face::Initials(text) => {
                let fg = if ring { bg } else { ink_on(&bg) };
                glyph(&cr, text, f64::from(px) * 0.40, true, fg, px);
            }
            Face::Emoji(text) => glyph(&cr, text, f64::from(px) * 0.52, false, gdk::RGBA::WHITE, px),
            Face::Picture(_) => {}
        }
    }
    drop_surface_into_texture(surface).unwrap_or_else(empty)
}

/// `text` with its ink centred in a `px` square.
fn glyph(cr: &cairo::Context, text: &str, height: f64, bold: bool, fg: gdk::RGBA, px: i32) {
    let layout = pangocairo::functions::create_layout(cr);
    let mut font = pango::FontDescription::from_string(if bold { "Sans Bold" } else { "Sans" });
    font.set_absolute_size(height * f64::from(pango::SCALE));
    layout.set_font_description(Some(&font));
    layout.set_text(text);
    let (ink, _) = layout.pixel_extents();
    let dx = (f64::from(px) - f64::from(ink.width())) / 2.0 - f64::from(ink.x());
    let dy = (f64::from(px) - f64::from(ink.height())) / 2.0 - f64::from(ink.y());
    cr.set_source_rgba(f64::from(fg.red()), f64::from(fg.green()), f64::from(fg.blue()), f64::from(fg.alpha()));
    cr.move_to(dx, dy);
    pangocairo::functions::show_layout(cr, &layout);
}

/// `text` alone, ink-centred on a clear square `size` points across: the
/// emoji picker's cells, drawn here so the renderer never caches the
/// glyphs, only pixels that go with the cell.
pub fn glyph_texture(text: &str, size: i32) -> gdk::Texture {
    let scale = display_scale();
    let px = size * scale;
    let Ok(surface) = cairo::ImageSurface::create(cairo::Format::ARgb32, px, px) else {
        return empty();
    };
    if let Ok(cr) = cairo::Context::new(&surface) {
        glyph(&cr, text, f64::from(px) * 0.8, false, gdk::RGBA::WHITE, px);
    }
    drop_surface_into_texture(surface).unwrap_or_else(empty)
}

fn drop_surface_into_texture(mut surface: cairo::ImageSurface) -> Option<gdk::Texture> {
    surface.flush();
    let (w, h, stride) = (surface.width(), surface.height(), surface.stride() as usize);
    let data = surface.data().ok()?.to_vec();
    // cairo's ARGB32 is premultiplied, in native byte order: BGRA here.
    let format = if cfg!(target_endian = "little") {
        gdk::MemoryFormat::B8g8r8a8Premultiplied
    } else {
        gdk::MemoryFormat::A8r8g8b8Premultiplied
    };
    Some(gdk::MemoryTexture::new(w, h, format, &glib::Bytes::from_owned(data), stride).upcast())
}

fn empty() -> gdk::Texture {
    gdk::MemoryTexture::new(1, 1, gdk::MemoryFormat::R8g8b8a8, &glib::Bytes::from_static(&[0, 0, 0, 0]), 4).upcast()
}

/// Copy a picture the user chose for a site into the app's own folder,
/// cropped square and no larger than it is ever shown, so the site does not
/// depend on the original staying where it was.
pub fn store_picture(site_id: &str, source: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let pb = gdk_pixbuf::Pixbuf::from_file(source).map_err(|e| e.to_string())?;
    let side = pb.width().min(pb.height());
    let square = pb.new_subpixbuf((pb.width() - side) / 2, (pb.height() - side) / 2, side, side);
    let target = 256.min(side);
    let scaled = square
        .scale_simple(target, target, gdk_pixbuf::InterpType::Bilinear)
        .ok_or_else(|| crate::i18n::i18n("The picture could not be read."))?;
    let dir = crate::paths::config_dir().join("pictures");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // A new name each time: the drawn circles are cached by path.
    let path = dir.join(format!("{site_id}-{}.png", crate::sites::new_id()));
    scaled.savev(&path, "png", &[]).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Remove the stored pictures of a site but `keep`.
pub fn forget_pictures(site_id: &str, keep: &str) {
    let dir = crate::paths::config_dir().join("pictures");
    let Ok(read) = std::fs::read_dir(&dir) else { return };
    for e in read.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with(&format!("{site_id}-")) && e.path().to_string_lossy() != keep {
            let _ = std::fs::remove_file(e.path());
        }
    }
}
