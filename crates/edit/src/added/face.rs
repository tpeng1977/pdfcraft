//! The face one added text draws with, when it isn't one of the standard three: a bundled
//! craft-fonts family, or a font file picked on this machine (simsun.ttc, msyh.ttc, SimHei…),
//! the way Acrobat's font menu offers installed fonts.
//!
//! Everything here hands the face's bytes to the shaper and the outline reader: the glyphs are
//! written into the PDF as Type 3 outlines, so the text stays selectable and searchable and the
//! file keeps its look on a machine without the font.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use pdfcraft_fonts::{GlyphError, GlyphOutline, ShapedCluster, ShapedScript};

use super::types::{AddedText, TextFace};
use super::EditError;

/// A face's program: a bundled face's bytes, or a file's (read once and kept).
#[derive(Clone)]
pub(super) enum FaceBytes {
    Bundled(&'static [u8]),
    File(Arc<Vec<u8>>),
}

impl FaceBytes {
    pub(super) fn slice(&self) -> &[u8] {
        match self {
            FaceBytes::Bundled(b) => b,
            FaceBytes::File(b) => b,
        }
    }
}

thread_local! {
    /// Files read on this thread, with the size and modification time they were read at, so a
    /// redrawn item (measuring, then painting) reads its font once.
    static FILES: RefCell<HashMap<(String, u16), ((u64, u64), Arc<Vec<u8>>)>> = RefCell::new(HashMap::new());
}

/// The face `t` asks for, or `None` when it names none or its file can't be read (the built-in
/// Chinese face then draws the text, so a file that moved doesn't blank a page).
pub(super) fn bytes_for(t: &AddedText) -> Option<FaceBytes> {
    bytes_of(t.face.as_ref()?)
}

/// The face `face` names, if it can be read.
pub(super) fn bytes_of(face: &TextFace) -> Option<FaceBytes> {
    match face {
        TextFace::Builtin(name) => pdfcraft_fonts::document_font_named(name).map(|f| FaceBytes::Bundled(f.bytes)),
        TextFace::File { path, index } => file_bytes(path, *index).map(FaceBytes::File),
    }
}

fn file_bytes(path: &str, index: u16) -> Option<Arc<Vec<u8>>> {
    let meta = std::fs::metadata(Path::new(path)).ok()?;
    let stamp = (meta.len(), meta.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs()));
    let key = (path.to_string(), index);
    if let Some((seen, bytes)) = FILES.with(|m| m.borrow().get(&key).cloned())
        && seen == stamp
    {
        return Some(bytes);
    }
    let raw = std::fs::read(path).ok()?;
    let bytes = if pdfcraft_fonts::sfnt::is_face_collection(&raw) {
        pdfcraft_fonts::sfnt::extract_face(&raw, usize::from(index)).map(Arc::new)?
    } else {
        Arc::new(raw)
    };
    // A file that isn't a font at all is not a face: the caller falls back to the built-in one.
    // Its glyphs are drawn as outlines, so an embedding-restricted or variable face is a face
    // here as it is in Word's font menu.
    pdfcraft_fonts::embedding::validate_outline(&bytes).ok()?;
    FILES.with(|m| m.borrow_mut().insert(key, (stamp, bytes.clone())));
    Some(bytes)
}

/// The name a message about this face calls it: its family from the file when readable, else the
/// file's name.
/// What a face is called where a person reads it: the family its program states (`SimHei`, or the
/// face's own name once the file is a single face), and the file's name only when the program
/// cannot be read — never an empty row.
pub fn name(face: &TextFace) -> String {
    match face {
        TextFace::Builtin(name) => name.clone(),
        TextFace::File { path, .. } => match bytes_of(face) {
            Some(bytes) => pdfcraft_fonts::embedding::names(bytes.slice()).map(|(family, _)| family).unwrap_or_else(|_| file_label(path)),
            None => file_label(path),
        },
    }
}

pub(super) fn label(t: &AddedText) -> String {
    t.face.as_ref().map(name).unwrap_or_default()
}

fn file_label(path: &str) -> String {
    Path::new(path).file_stem().and_then(|s| s.to_str()).unwrap_or(path).to_string()
}

/// Whether the face maps a drawing glyph for `c`.
pub(super) fn covers(bytes: &FaceBytes, c: char) -> bool {
    pdfcraft_fonts::face_has_char(bytes.slice(), c)
}

/// The advance of `c` in the face, in em.
pub(super) fn advance(bytes: &FaceBytes, c: char) -> Option<f64> {
    pdfcraft_fonts::face_advance(bytes.slice(), c)
}

/// `text` shaped in the face, in the script its characters name.
pub(super) fn shape(bytes: &FaceBytes, text: &str, rtl: bool) -> Result<Vec<ShapedCluster>, GlyphError> {
    let kind = if text.chars().any(super::layout::is_cjk) { ShapedScript::Cjk } else { ShapedScript::Latin };
    pdfcraft_fonts::shape_in_face(bytes.slice(), text, rtl, kind)
}

/// A bounded outline of glyph `id` in the face.
pub(super) fn glyph(bytes: &FaceBytes, id: u32) -> Result<GlyphOutline, GlyphError> {
    pdfcraft_fonts::face_glyph(bytes.slice(), id)
}

/// What a shaping or outline failure in the picked face reads as: the face by name.
pub(super) fn error(e: GlyphError, text: &str, name: &str) -> EditError {
    EditError::Invalid(match e {
        GlyphError::NoFont => format!("\"{name}\" can't be read as a font"),
        GlyphError::Missing => format!("\"{name}\" has no glyph for \"{text}\""),
        GlyphError::TooComplex => format!("\"{name}\"'s glyphs for \"{text}\" are too complex"),
    })
}
