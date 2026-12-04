use super::layout::{
    Piece, arabic_error, cjk_error, hebrew_error, is_arabic, is_cjk, is_hebrew, is_thai, latin_shaped, latin_width, norm, run_segments,
    shaped_layout, shaped_layout_with, text_rect, thai_error, wrapped,
};
use super::types::{AddedText, Align, Family, Ink, TextFace};
use super::{
    Content, Dict, Document, EditError, GlyphError, GlyphOutline, Object, PdfString, ShapedScript, align_code, face, literal, matrix_number, n,
    shaped_glyph, win_ansi,
};
use pdfcraft_fonts::shaped_text::{self, ShapedFonts};

fn font_name(base: &str) -> String {
    format!("PCF{}", base.replace('-', ""))
}

#[cfg(test)]
pub(super) use pdfcraft_fonts::shaped_text::GLYPHS_PER_FONT;

/// A line of a shaped-text item after layout: its text, whether its paragraph runs right to left,
/// its paragraph, its pieces in drawing order and its width at the item's size.
pub(super) type LaidLine = (String, bool, usize, Vec<Piece>, f64);

/// Where line `i` (`w` wide unstretched, with `spaces` spaces) starts in the box `r`, and its word
/// spacing. `paragraphs` holds each line's paragraph: a line takes its paragraph's alignment, and
/// every line of a justified paragraph but its last is stretched to the box's width.
fn placed(t: &AddedText, r: [f64; 4], paragraphs: &[usize], i: usize, w: f64, spaces: usize, rtl: bool) -> (f64, f64) {
    let paragraph = paragraphs.get(i).copied().unwrap_or(0);
    let align = t.paragraph_align(paragraph);
    let ends_paragraph = paragraphs.get(i + 1) != Some(&paragraph);
    let tw = if align == Align::Justify && !ends_paragraph && spaces > 0 { ((r[2] - r[0]) - w).max(0.0) / spaces as f64 } else { 0.0 };
    let x = match align {
        // A right-to-left paragraph's unstretched last line ends at the right edge.
        Align::Justify if rtl => r[2] - w - tw * spaces as f64,
        Align::Left | Align::Justify => r[0],
        Align::Center => r[0] + ((r[2] - r[0]) - w) / 2.0,
        Align::Right => r[2] - w,
    };
    (x, tw)
}

/// Draw a text item that has Arabic, Hebrew or Thai in it. Each line is laid out in display order; their glyphs
/// come from Type 3 fonts drawn from the craft-fonts face's outlines (no font file is embedded),
/// with a ToUnicode map for copy and search. Other text uses the item's standard font.
fn draw_shaped(doc: &mut Document, t: &AddedText, taken: &Dict, fonts: &mut Dict, out: &mut Vec<u8>) -> Result<(), EditError> {
    let laid = wrapped(t)
        .into_iter()
        .map(|(line, _, rtl, paragraph)| shaped_layout(t, &line, rtl).map(|(pieces, w)| (line, rtl, paragraph, pieces, w)))
        .collect::<Result<Vec<_>, _>>()?;
    match face::bytes_for(t) {
        // Glyph ids belong to the picked face: read its outlines, whatever script a cluster names.
        Some(bytes) => draw_laid_shaped(doc, t, &laid, taken, fonts, out, |_, id| face::glyph(&bytes, id)),
        None => draw_laid_shaped(doc, t, &laid, taken, fonts, out, shaped_glyph),
    }
}

/// [`draw_shaped`] for items whose parts take other looks (runs): each line is split where its
/// look changes, and each piece is shaped, sized and coloured by the look covering it, from that
/// look's own face. Bold is drawn as a stroke over the fill, as Acrobat fakes it for a face with
/// no bold cut.
fn draw_runs(doc: &mut Document, t: &AddedText, taken: &Dict, fonts: &mut Dict, out: &mut Vec<u8>) -> Result<(), EditError> {
    let r = text_rect(t);
    let latin = font_name(t.family.base_font(t.bold, t.italic));
    out.extend_from_slice(b"BT\n");
    if t.char_spacing != 0.0 {
        out.extend(format!("{} Tc\n", n(t.char_spacing)).bytes());
    }
    let laid = wrapped(t);
    let paragraphs: Vec<usize> = laid.iter().map(|(_, _, _, p)| *p).collect();
    let mut top = r[3];
    for (i, (line, at, rtl, _)) in laid.iter().enumerate() {
        let segments = run_segments(t, line, *at, *rtl)?;        // A line is spaced for its tallest piece: 36 pt beside 12 pt sets the line's height.
        let size = segments.iter().map(|s| s.size).fold(0.0, f64::max).max(t.size);
        let w: f64 = segments.iter().map(|s| s.width).sum();
        let y = top - 0.95 * size;
        top -= 1.2 * size;
        let (x, tw) = placed(t, r, &paragraphs, i, w, line.matches(' ').count(), *rtl);
        let logical: String = line.encode_utf16().map(|u| format!("{u:04X}")).collect();
        out.extend(format!("/Span <</ActualText <FEFF{logical}>>> BDC\n").bytes());
        let mut pen = x;
        for (k, seg) in segments.iter().enumerate() {
            // Where this look starts: the widths of the looks before it.
            pen = x + segments[..k].iter().map(|s| s.width).sum::<f64>();
            // The ink of the item paints its own colour; a run's colour is RGB.
            if seg.color == t.color && t.ink.is_some() {
                out.extend(t.fill_op().into_bytes());
            } else {
                let (red, green, blue) = (n(seg.color[0]), n(seg.color[1]), n(seg.color[2]));
                out.extend(format!("{red} {green} {blue} rg {red} {green} {blue} RG\n").bytes());
            }
            if seg.bold {
                out.extend(format!("{} w 2 Tr\n", n(seg.size * 0.03)).bytes());
            }
            let (pieces, _) = shaped_layout_with(t, &seg.text, *rtl, seg.face.clone(), seg.name.clone(), seg.size, seg.bold, seg.italic)?;
            // Glyph resources for this look's letters, its Type 3 fonts named after its face.
            let clusters: Vec<_> = pieces
                .iter()
                .flat_map(|p| match p {
                    Piece::Shaped(c) => c.clone(),
                    Piece::Latin(_) => Vec::new(),
                })
                .collect();
            if !clusters.is_empty() {
                // A face has no oblique of its own: the glyph outlines themselves lean, as Acrobat
                // slants a face without one. A shift of the text space would not do — the pages
                // keep the lean as outlines, which every reader draws the same way.
                let italic = seg.italic;
                let glyphs: Box<dyn Fn(ShapedScript, u32) -> Result<GlyphOutline, GlyphError>> = match &seg.face {
                    Some(bytes) => {
                        let bytes = bytes.clone();
                        Box::new(move |_, id| face::glyph(&bytes, id).map(|g| if italic { slanted(g) } else { g }))
                    }
                    None => Box::new(move |s, id| shaped_glyph(s, id).map(|g| if italic { slanted(g) } else { g })),
                };
                let shaped = ShapedFonts::new(
                    shaped_text::clusters([pieces.as_slice()]),
                    glyphs,
                    taken,
                    fonts,
                    "PCAr",
                    seg.name.as_deref(),
                    &mut |o| Object::Ref(doc.add(o)),
                )
                .map_err(|(e, c)| match &seg.name {
                    Some(name) => face::error(e, &c.text, name),
                    None => cjk_error(e, &c.text),
                })?;
                let mut current = None;
                let mut latin = latin.clone();
                if seg.face.is_none() {
                    latin = font_name(t.family.base_font(seg.bold, seg.italic));
                }
                shaped.show_line(
                    out,
                    &pieces,
                    pen,
                    y,
                    seg.size,
                    &latin,
                    |s| win_ansi(s),
                    |s| t.family.width(s, seg.size, seg.bold, seg.italic) + t.char_spacing * s.chars().count() as f64,
                    &mut current,
                );
            } else {
                // Latin only: the item's standard font at the run's size, its oblique face when the
                // run is italic.
                let latin = font_name(t.family.base_font(seg.bold, seg.italic));
                for piece in &pieces {
                    if let Piece::Latin(s) = piece {
                        out.extend(format!("/{latin} {} Tf 1 0 0 1 {} {} Tm ", n(seg.size), n(pen), n(y)).bytes());
                        out.extend(literal(&win_ansi(s)));
                        out.extend_from_slice(b" Tj\n");
                        pen += t.family.width(s, seg.size, seg.bold, seg.italic) + t.char_spacing * s.chars().count() as f64;
                    }
                }
            }
            if seg.bold {
                out.extend_from_slice(b"0 Tr\n");
            }
        }
        out.extend_from_slice(b"EMC\n");
    }
    out.extend_from_slice(b"ET\n");
    Ok(())
}

/// [`draw_shaped`] for lines that are already laid out. `outline` is the source of glyph outlines
/// for a script's face (the craft-fonts faces, or a stand-in in tests).
pub(super) fn draw_laid_shaped(
    doc: &mut Document,
    t: &AddedText,
    laid: &[LaidLine],
    taken: &Dict,
    fonts: &mut Dict,
    out: &mut Vec<u8>,
    outline: impl Fn(ShapedScript, u32) -> Result<GlyphOutline, GlyphError>,
) -> Result<(), EditError> {
    let r = text_rect(t);
    let latin = font_name(t.family.base_font(t.bold, t.italic));
    let picked_name = t.face.as_ref().map(|_| face::label(t));
    let shaped = ShapedFonts::new(
        shaped_text::clusters(laid.iter().map(|(_, _, _, pieces, _)| pieces.as_slice())),
        outline,
        taken,
        fonts,
        "PCAr",
        // The picked face's own family, so a reader's font list names the font really drawn.
        picked_name.as_deref(),
        &mut |o| Object::Ref(doc.add(o)),
    )
    .map_err(|(e, c)| match &picked_name {
            // The picked face draws clusters of any script: name it in the message.
            Some(name) => face::error(e, &c.text, name),
            None => match c.script {
                ShapedScript::Arabic => arabic_error(e, &c.text),
                ShapedScript::Hebrew => hebrew_error(e, &c.text),
                ShapedScript::Thai => thai_error(e, &c.text),
                ShapedScript::Cjk => cjk_error(e, &c.text),
                ShapedScript::Latin => EditError::Invalid(pdfcraft_fonts::shaped_text::latin_message(e, &c.text)),
            },
        })?;
    out.extend(format!("BT {}\n", t.fill_op()).bytes());
    if t.char_spacing != 0.0 {
        out.extend(format!("{} Tc\n", n(t.char_spacing)).bytes());
    }
    let paragraphs: Vec<usize> = laid.iter().map(|(_, _, p, ..)| *p).collect();
    for (i, (line, rtl, _, pieces, w)) in laid.iter().enumerate() {
        // Shaped glyphs are painted in visual order. Keep the original line's typing order
        // explicitly, including marks, ligatures, digits and mixed-script punctuation.
        let logical: String = line.encode_utf16().map(|u| format!("{u:04X}")).collect();
        out.extend(format!("/Span <</ActualText <FEFF{logical}>>> BDC\n").bytes());
        let spaces = line.matches(' ').count();
        let (x, tw) = placed(t, r, &paragraphs, i, *w, spaces, *rtl);
        let y = r[3] - (i as f64 * 1.2 + 0.95) * t.size;
        let mut pen = x;
        let mut current = None;
        for piece in pieces {
            match piece {
                Piece::Latin(s) => {
                    out.extend(format!("/{latin} {} Tf {} Tw 1 0 0 1 {} {} Tm ", n(t.size), n(tw), n(pen), n(y)).bytes());
                    out.extend(literal(&win_ansi(s)));
                    out.extend_from_slice(b" Tj\n");
                    current = None;
                    pen += latin_width(t, s) + tw * s.matches(' ').count() as f64;
                }
                Piece::Shaped(clusters) => pen = shaped.show(out, clusters, pen, y, t.size, t.char_spacing, tw, &mut current),
            }
        }
        out.extend_from_slice(b"EMC\n");
    }
    out.extend_from_slice(b"ET\n");
    Ok(())
}

/// Forward slant of a glyph drawn as faux italic (about 12°), the shear the typed signatures use.
const FAUX_SLANT: f64 = 0.21;

/// A glyph outline leaning right as faux italic: every point moves by `FAUX_SLANT × y`, so the
/// feet stay on the baseline and the tops lean, and the advance width is what it was.
fn slanted(mut g: GlyphOutline) -> GlyphOutline {
    let mut bbox = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for contour in &mut g.contours {
        for p in contour.iter_mut() {
            p[0] += FAUX_SLANT * p[1];
            bbox = [bbox[0].min(p[0]), bbox[1].min(p[1]), bbox[2].max(p[0]), bbox[3].max(p[1])];
        }
    }
    // A reader that clips a Type 3 glyph to its box must get the lean too.
    if bbox[0] <= bbox[2] {
        g.bbox = bbox;
    }
    g
}

/// The resource name and dictionary of one of the standard fonts, for the item's own look or a
/// run's: a run can take a weight or slant the item does not, and `/Tf` must name a resource the
/// page has.
fn standard_font(family: Family, bold: bool, italic: bool, text: &str) -> (String, Dict) {
    let base = family.base_font(bold, italic);
    let name = font_name(base);
    let mut font = Dict::new();
    font.set(b"Type".to_vec(), Object::name("Font"));
    font.set(b"Subtype".to_vec(), Object::name("Type1"));
    font.set(b"BaseFont".to_vec(), Object::name(base));
    if family != Family::Courier || !text.is_ascii() {
        font.set(b"Encoding".to_vec(), Object::name("WinAnsiEncoding"));
    }
    (name, font)
}

/// Content and resources for an item; `view` maps display space to user space. `taken` holds the
/// page's font names. `existing`: the item is being replaced, so a build without the Arabic or
/// Hebrew face keeps drawing that text as `?`, as before it was supported, rather than refusing to
/// move it.
pub(super) fn draw(doc: &mut Document, c: &Content, view: [f64; 6], taken: &Dict, existing: bool) -> Result<(Vec<u8>, Dict), EditError> {
    let mut res = Dict::new();
    let mut out = format!(
        "q {} {} {} {} {} {} cm\n",
        matrix_number(view[0]),
        matrix_number(view[1]),
        matrix_number(view[2]),
        matrix_number(view[3]),
        matrix_number(view[4]),
        matrix_number(view[5])
    )
    .into_bytes();
    match c {
        Content::Text(t) => {
            let (name, font) = standard_font(t.family, t.bold, t.italic, &t.text);
            let mut fonts = Dict::new();
            fonts.set(name.clone().into_bytes(), Object::Dict(font));
            // A run's own weight or slant is another standard face; name it before the stream.
            for run in &t.runs {
                let (name, font) = standard_font(
                    t.family,
                    run.bold.unwrap_or(t.bold),
                    run.italic.unwrap_or(t.italic),
                    &t.text,
                );
                if fonts.get(name.as_bytes()).is_none() {
                    fonts.set(name.into_bytes(), Object::Dict(font));
                }
            }
            let face_or_new = |has: fn(char) -> bool, face: bool| t.text.chars().any(has) && (face || !existing);
            // Parts of the text with their own look (the Format text panel on a selection): each
            // piece is drawn by the face covering it. Slanted text takes this path too, its faces
            // having no oblique cut of their own. Joining scripts keep the line-level layout.
            if (t.has_runs() || t.italic) && !t.text.chars().any(|c| is_arabic(c) || is_hebrew(c) || is_thai(c)) {
                draw_runs(doc, t, taken, &mut fonts, &mut out)?;
                res.set(b"Font".to_vec(), Object::Dict(fonts));
                out.extend_from_slice(b"Q\n");
                return Ok((out, res));
            }
            if t.face.is_some()
                || t.text.chars().any(is_thai)
                || face_or_new(is_arabic, pdfcraft_fonts::document_arabic_font().is_some())
                || face_or_new(is_hebrew, pdfcraft_fonts::document_hebrew_font(false).is_some())
                || face_or_new(is_cjk, pdfcraft_fonts::document_chinese_font().is_some())
                || t.text.chars().any(latin_shaped)
            {
                draw_shaped(doc, t, taken, &mut fonts, &mut out)?;
                res.set(b"Font".to_vec(), Object::Dict(fonts));
                out.extend_from_slice(b"Q\n");
                return Ok((out, res));
            }
            res.set(b"Font".to_vec(), Object::Dict(fonts));
            let r = text_rect(t);
            out.extend(format!("BT /{name} {} Tf {}\n", n(t.size), t.fill_op()).bytes());
            if t.char_spacing != 0.0 {
                out.extend(format!("{} Tc\n", n(t.char_spacing)).bytes());
            }
            let all = wrapped(t);
            let paragraphs: Vec<usize> = all.iter().map(|(_, _, _, p)| *p).collect();
            for (i, (line, ..)) in all.iter().enumerate() {
                let w = latin_width(t, line);
                // Baseline: 0.8 em below the line top.
                let y = r[3] - (i as f64 * 1.2 + 0.95) * t.size;
                // Justified: word spacing makes every line of a paragraph but its last fill the box.
                let (x, tw) = placed(t, r, &paragraphs, i, w, line.matches(' ').count(), false);
                out.extend(format!("1 0 0 1 {} {} Tm {} Tw ", n(x), n(y), n(tw)).bytes());
                out.extend(literal(&win_ansi(line)));
                out.extend_from_slice(b" Tj\n");
            }
            out.extend_from_slice(b"ET\n");
        }
        Content::Image(i) => {
            if !matches!(&*doc.get(i.image), Object::Stream(s) if s.dict.name(b"Subtype") == Some(b"Image")) {
                return Err(EditError::Invalid("not an image".into()));
            }
            let r = norm(i.rect);
            let name = format!("PCImg{}", i.image.num);
            let mut xo = Dict::new();
            xo.set(name.clone().into_bytes(), Object::Ref(i.image));
            res.set(b"XObject".to_vec(), Object::Dict(xo));
            let [a, b, c, d, e, f] = i.matrix().0;
            // Clip to the box: the cropped-away parts stay hidden.
            out.extend(
                format!(
                    "{} {} {} {} re W n {} {} {} {} {} {} cm /{name} Do\n",
                    n(r[0]),
                    n(r[1]),
                    n(r[2] - r[0]),
                    n(r[3] - r[1]),
                    n(a),
                    n(b),
                    n(c),
                    n(d),
                    n(e),
                    n(f)
                )
                .bytes(),
            );
        }
    }
    out.extend_from_slice(b"Q\n");
    Ok((out, res))
}

pub(super) fn params(c: &Content) -> Dict {
    let mut d = Dict::new();
    let arr = |v: &[f64]| Object::Array(v.iter().map(|x| Object::Real(*x)).collect());
    match c {
        Content::Text(t) => {
            d.set(b"Kind".to_vec(), Object::name("Text"));
            d.set(b"Text".to_vec(), PdfString::text(&t.text));
            d.set(b"Font".to_vec(), Object::name(t.family.base_font(t.bold, t.italic)));
            // The face the text is drawn with, when it isn't the standard font: a bundled family's
            // name, or a file and its face index. Reopening the document redraws it the same way.
            match &t.face {
                Some(TextFace::Builtin(name)) => {
                    let mut f = Dict::new();
                    f.set(b"Name".to_vec(), PdfString::text(name));
                    d.set(b"Face".to_vec(), Object::Dict(f));
                }
                Some(TextFace::File { path, index }) => {
                    let mut f = Dict::new();
                    f.set(b"Path".to_vec(), PdfString::text(path));
                    f.set(b"Index".to_vec(), Object::Int(i64::from(*index)));
                    d.set(b"Face".to_vec(), Object::Dict(f));
                }
                None => {}
            }
            d.set(b"Size".to_vec(), Object::Real(t.size));
            d.set(b"Color".to_vec(), arr(&t.color));
            // The ink beside its RGB look, which a reader that knows no ink keeps showing.
            match t.painted_ink() {
                Some(Ink::Gray(g)) => d.set(b"Gray".to_vec(), Object::Real(g)),
                Some(Ink::Cmyk(c)) => d.set(b"CMYK".to_vec(), arr(&c)),
                None => {}
            }
            d.set(b"Align".to_vec(), Object::Int(align_code(t.align)));
            // Each paragraph's own alignment, or null where it follows /Align.
            let aligns = crate::paragraph_align::tidy(t.aligns.clone(), t.align);
            if !aligns.is_empty() {
                d.set(b"Aligns".to_vec(), Object::Array(aligns.iter().map(|a| a.map_or(Object::Null, |a| Object::Int(align_code(a)))).collect()));
            }
            d.set(b"Rect".to_vec(), arr(&text_rect(t)));
            if t.char_spacing != 0.0 {
                d.set(b"CharSpacing".to_vec(), Object::Real(t.char_spacing));
            }
            // Parts of the text drawn unlike the rest: the Format text panel applied to a selection.
            if t.has_runs() {
                let runs: Vec<Object> = t
                    .runs
                    .iter()
                    .map(|r| {
                        let mut d = Dict::new();
                        d.set(b"Start".to_vec(), Object::Int(r.start as i64));
                        d.set(b"End".to_vec(), Object::Int(r.end as i64));
                        match &r.face {
                            Some(TextFace::Builtin(name)) => {
                                let mut f = Dict::new();
                                f.set(b"Name".to_vec(), PdfString::text(name));
                                d.set(b"Face".to_vec(), Object::Dict(f));
                            }
                            Some(TextFace::File { path, index }) => {
                                let mut f = Dict::new();
                                f.set(b"Path".to_vec(), PdfString::text(path));
                                f.set(b"Index".to_vec(), Object::Int(i64::from(*index)));
                                d.set(b"Face".to_vec(), Object::Dict(f));
                            }
                            None => {}
                        }
                        if let Some(size) = r.size {
                            d.set(b"Size".to_vec(), Object::Real(size));
                        }
                        if let Some(bold) = r.bold {
                            d.set(b"Bold".to_vec(), Object::Bool(bold));
                        }
                        if let Some(italic) = r.italic {
                            d.set(b"Italic".to_vec(), Object::Bool(italic));
                        }
                        if let Some(color) = r.color {
                            d.set(b"Color".to_vec(), arr(&color));
                        }
                        Object::Dict(d)
                    })
                    .collect();
                d.set(b"Runs".to_vec(), Object::Array(runs));
            }
        }
        Content::Image(i) => {
            d.set(b"Kind".to_vec(), Object::name("Image"));
            d.set(b"Image".to_vec(), Object::Ref(i.image));
            d.set(b"Rect".to_vec(), arr(&norm(i.rect)));
            if i.rotation % 4 != 0 {
                d.set(b"Rotate".to_vec(), Object::Int(i64::from(i.rotation % 4) * 90));
            }
            if i.flip_h {
                d.set(b"FlipH".to_vec(), Object::Bool(true));
            }
            if i.flip_v {
                d.set(b"FlipV".to_vec(), Object::Bool(true));
            }
            if i.crop != [0.0; 4] {
                d.set(b"Crop".to_vec(), arr(&i.crop));
            }
        }
    }
    d
}

/// Existing Thai text uses absolute shaped glyph positions. Reuse Add Text's bounded outline
/// writer instead of trying to embed the matching craft-fonts variable program as a static face.
pub(crate) fn thai_glyph_resources(
    doc: &mut Document,
    fonts: &mut Dict,
    shaped: &pdfcraft_fonts::source_shaping::ShapedRun,
) -> Result<Vec<(String, Vec<u8>)>, EditError> {
    if shaped.glyphs.len() > 65_534 {
        return Err(EditError::Invalid("shaped row exceeds its geometry budget".into()));
    }
    let mut outlines = std::collections::HashMap::new();
    let mut clusters = Vec::new();
    let mut index = std::collections::HashMap::new();
    let mut indices = Vec::new();
    for glyph in &shaped.glyphs {
        let id = glyph.id.to_u32();
        let key = (ShapedScript::Thai, id);
        if let std::collections::hash_map::Entry::Vacant(entry) = outlines.entry(key) {
            entry.insert(shaped_glyph(ShapedScript::Thai, id).map_err(|e| thai_error(e, &glyph.text))?);
        }
        let at = *index.entry((id, glyph.text.as_str())).or_insert_with(|| {
            let at = clusters.len();
            let width = outlines.get(&key).map_or(0.0, |g| g.width);
            clusters.push(pdfcraft_fonts::ShapedCluster {
                script: ShapedScript::Thai,
                glyphs: vec![(id, [0.0, 0.0])],
                advance: width,
                text: glyph.text.clone(),
            });
            at
        });
        indices.push(at);
    }
    // Validate all outlines before adding resources. Type 3 character codes are single bytes;
    // shard long rows and return the appropriate resource/code for every positioned glyph.
    let mut names = Vec::new();
    for chunk in clusters.chunks(shaped_text::GLYPHS_PER_FONT) {
        let refs: Vec<_> = chunk.iter().collect();
        let font = shaped_text::add_type3_font(doc, &refs, &outlines);
        doc.update_dict(font, |f| f.set(b"Name".to_vec(), Object::name("PCThai")))?;
        let mut name = format!("PCThai{}", font.num);
        while fonts.contains(name.as_bytes()) {
            name.push('_');
        }
        fonts.set(name.as_bytes().to_vec(), Object::Ref(font));
        names.push(name);
    }
    indices
        .into_iter()
        .map(|at| {
            let name = names.get(at / shaped_text::GLYPHS_PER_FONT).ok_or_else(|| EditError::Invalid("Thai font resource is missing".into()))?;
            let code = u8::try_from(at % shaped_text::GLYPHS_PER_FONT + 1).map_err(|_| EditError::Invalid("Thai glyph limit".into()))?;
            Ok((name.clone(), vec![code]))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Faux italic leans the glyph itself: every point moves by the slant times its height, the
    /// advance stays, and the box covers the lean so a reader clipping to it draws the whole glyph.
    #[test]
    fn a_slanted_glyph_leans_without_getting_wider() {
        let g = GlyphOutline { contours: vec![vec![[0.0, 0.0], [0.0, 500.0], [400.0, 500.0], [400.0, 0.0]]], width: 500.0, bbox: [0.0, 0.0, 400.0, 500.0] };
        let s = slanted(g.clone());
        assert_eq!(s.width, g.width, "the advance is the upright face's");
        assert_eq!(s.contours[0][0], [0.0, 0.0], "the foot stays on the baseline");
        assert!((s.contours[0][1][0] - FAUX_SLANT * 500.0).abs() < 1e-9, "{:?}", s.contours[0][1]);
        assert_eq!(s.contours[0][1][1], 500.0);
        assert_eq!(s.bbox, [0.0, 0.0, 400.0 + FAUX_SLANT * 500.0, 500.0]);
    }
}
