//! Faces the inline editor draws with: an added text set in a face other than the interface fonts
//! (宋体, 楷体, 行楷, 微软雅黑, a font file…) is typed into and previewed in that very face, so the
//! box shows what the page will keep, as Word and Acrobat do. Each face becomes a font family of
//! its own in the egui context, registered once and kept.

use std::collections::HashSet;
use std::path::Path;

use pdfcraft_engine::TextFace;

/// Where the registered face names are kept in the context's data.
#[allow(deprecated)]
fn kept() -> egui::Id {
    egui::Id::new("pdfcraft-editor-face-families")
}

/// The name a face's egui family is registered under: one per face, stable while the file keeps its
/// path and number.
fn key(face: &TextFace) -> String {
    fnv(&match face {
        TextFace::Builtin(name) => format!("b:{name}"),
        TextFace::File { path, index } => format!("f:{path}#{index}"),
    })
}

/// A 64-bit hash of `s` in hex: a family name egui takes whatever characters the path holds.
fn fnv(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x1_0000_01b3);
    }
    format!("pc-face-{h:016x}")
}

/// The bytes of the face as one face: a collection's own face is taken out of it, since egui lays
/// text out from a font's first face.
fn program(face: &TextFace) -> Option<Vec<u8>> {
    match face {
        TextFace::Builtin(name) => pdfcraft_fonts::document_font_named(name).map(|f| f.bytes.to_vec()),
        TextFace::File { path, index } => {
            let raw = std::fs::read(Path::new(path)).ok()?;
            if pdfcraft_fonts::sfnt::is_face_collection(&raw) { pdfcraft_fonts::sfnt::extract_face(&raw, usize::from(*index)) } else { Some(raw) }
        }
    }
}

/// The egui family `face` draws in, registered the first time it is asked for; `None` for a face
/// whose file can't be read (the interface fonts draw the text for that pass).
pub(crate) fn family(ctx: &egui::Context, face: &TextFace) -> Option<egui::FontFamily> {
    let name = key(face);
    let registered = ctx.data_mut(|d| d.get_temp::<HashSet<String>>(kept()).is_some_and(|set| set.contains(&name)));
    if !registered {
        let bytes = program(face)?;
        ctx.add_font(egui::FontInsert::new(
            &name,
            egui::FontData::from_owned(bytes),
            vec![egui::InsertFontFamily { family: egui::FontFamily::Name(name.clone().into()), priority: egui::FontPriority::Highest }],
        ));
        ctx.data_mut(|d| {
            let mut set = d.get_temp::<HashSet<String>>(kept()).unwrap_or_default();
            set.insert(name.clone());
            d.insert_temp(kept(), set);
        });
    }
    Some(egui::FontFamily::Name(name.into()))
}

/// The font the inline editor draws text of `size` with, `bold` or not: the face's own when it
/// names one, else the interface family the standard look takes (`natural`, or Word's semibold for
/// bold).
pub(crate) fn font(ctx: &egui::Context, face: Option<&TextFace>, natural: egui::FontFamily, size: f32, bold: bool) -> egui::FontId {
    let fallback = if bold { egui::FontFamily::Name("semibold".into()) } else { natural };
    let family = face.and_then(|f| family(ctx, f)).unwrap_or(fallback);
    egui::FontId::new(size, family)
}
