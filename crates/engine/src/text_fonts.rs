//! Explicit document-font discovery. Interface fallbacks never enter this catalogue.
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use craft_font_catalog::{Catalog, FontEnv};

#[derive(Clone, Debug)]
pub struct FontFile {
    pub path: PathBuf,
    pub family: String,
    pub face: String,
}

/// The families the build's own craft-fonts faces carry (Noto Sans CJK SC, LXGW WenKai Lite…):
/// what an added text's face picker lists past the installed files, and what `face` names.
pub fn bundled_families() -> Vec<&'static str> {
    pdfcraft_fonts::document_font_families()
}

/// The font folders of this platform, the system's and the user's, as the font catalogue lists
/// them; discovery is performed only on request.
pub fn installed_directories() -> Vec<PathBuf> {
    craft_font_catalog::font_dirs(&FontEnv::from_process())
}

/// The machine's installed faces in one catalogue, scanned once per process. It is what the names
/// a font is known by resolve through: the English family (`SimHei`) and the name Windows shows
/// (`黑体`), at any of the family's styles, all reach the same face — a name in Chinese is as good
/// as one in English, which is a basic expectation of a UTF-8 build, not a convenience.
pub fn installed_catalog() -> &'static Arc<Catalog> {
    static CATALOG: OnceLock<Arc<Catalog>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let files = discover(&installed_directories()).into_iter().map(|f| f.path).collect();
        Arc::new(Catalog::of_files(files))
    })
}

/// The installed face a family name — English or the localized name Windows shows — and a style
/// mean, as the file and face index an added text stores. `None` when the machine has no such
/// family, so callers can say which name they could not find.
pub fn face_named(family: &str, style: Option<&str>) -> Option<pdfcraft_edit::TextFace> {
    let (face, _) = installed_catalog().resolve(family, style.unwrap_or("Regular"))?;
    let path = face.path?;
    Some(pdfcraft_edit::TextFace::File { path: path.to_string_lossy().into_owned(), index: u16::try_from(face.index).unwrap_or(0) })
}

/// Bounded scan with resolved roots and no descendant symlinks.
/// Every face whose program can be read is listed: a font menu that leaves out the faces the
/// machine's other applications offer (because their `/OS/2` permissions merely restrict
/// embedding, or because they are variable) is the menu users compare against Word and call
/// short. Nothing of the program is written into the document — Add text draws the glyphs as
/// outlines — so listing, and drawing, needs only a readable face.
/// The caller controls roots (automation resolves confinement before calling this).
pub fn discover(roots: &[PathBuf]) -> Vec<FontFile> {
    // The font folders of Windows hold about 610 MB of programs, and a face a budget skipped is
    // exactly the face a user expects to find: the allowance now covers a whole machine's fonts,
    // the 4× read allowance keeps a folder of unusable files from stalling the scan.
    discover_budgeted(roots, 1200u64 << 20)
}

/// The Chinese faces Windows installs, scanned before anything else: they sort late in a large
/// font folder (s…, m…), so a budget that runs out in the Latin ones would never reach them — and
/// they are the ones an Acrobat-style font menu is asked for first.
const SYSTEM_CHINESE_FONTS: [&str; 10] =
    ["simsun.ttc", "simhei.ttf", "simkai.ttf", "simfang.ttf", "msyh.ttc", "msyhbd.ttc", "msjh.ttc", "Deng.ttf", "simsunb.ttf", "STSONG.TTF"];

/// Bounded scan with resolved roots and no descendant symlinks. A font program up to 64 MiB is
/// read: Windows' Chinese faces are large (simsun.ttc 17.5 MB, msyh.ttc 18.8 MB, SimHei 9.3 MB)
/// and each face of a collection is repacked to a standalone face below. `budget` caps the total
/// size of the fonts listed: a rejected file (unreadable, not openly licensed, a duplicate)
/// does not spend it. Every file read
/// counts against four times the budget, so a folder of unusable fonts cannot stall the scan.
pub fn discover_budgeted(roots: &[PathBuf], mut budget: u64) -> Vec<FontFile> {
    use std::io::Read;
    // User font directories themselves are often links. Resolve only the explicitly
    // supplied roots; links found below them must not escape an automation read root.
    let mut pending: Vec<_> = roots.iter().take(16).filter_map(|r| r.canonicalize().ok()).map(|r| (r, 0usize)).collect();
    // The root dirs are a stack: the Chinese files pushed now are read before their folders.
    for root in roots.iter().take(16) {
        for name in SYSTEM_CHINESE_FONTS {
            let path = root.join(name);
            if path.is_file() {
                if let Ok(path) = path.canonicalize() {
                    pending.push((path, 0));
                }
            }
        }
    }
    let mut files = Vec::new();
    let mut entries = 0usize;
    let mut read_allowance = budget.saturating_mul(4);
    let mut seen = std::collections::HashSet::new();
    let mut seen_face_content = std::collections::HashSet::new();
    while let Some((path, depth)) = pending.pop() {
        if entries >= 4096 || budget == 0 || read_allowance == 0 {
            break;
        }
        entries += 1;
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        if meta.file_type().is_symlink() || !seen.insert(path.clone()) {
            continue;
        }
        if meta.is_dir() && depth < 4 {
            if let Ok(children) = std::fs::read_dir(&path) {
                let remaining = 4096usize.saturating_sub(entries.saturating_add(pending.len()));
                // Best effort: unreadable entries are skipped and do not count against the entry allowance.
                let mut sorted_children: Vec<_> = children.filter_map(Result::ok).take(remaining).map(|p| p.path()).collect();
                sorted_children.sort();
                pending.extend(sorted_children.into_iter().rev().map(|p| (p, depth + 1)));
            }
        } else if meta.is_file() && meta.len() <= (64 << 20) && font_extension(&path) {
            if meta.len() > budget || meta.len() > read_allowance {
                continue;
            }
            read_allowance = read_allowance.saturating_sub(meta.len());
            let mut bytes = Vec::new();
            let read = std::fs::File::open(&path).and_then(|f| f.take(meta.len().saturating_add(1)).read_to_end(&mut bytes));
            if read.is_err() || bytes.len() != meta.len() as usize {
                continue;
            }
            // A collection (`.ttc`, `.otc`) holds several faces: each is repacked as a standalone
            // font, because everything downstream reads single-face bytes. The repacked face is
            // kept in the cache so the path a pick hands on leads to the face it named.
            let mut candidates: Vec<(PathBuf, Vec<u8>)> = Vec::new();
            if pdfcraft_fonts::sfnt::is_face_collection(&bytes) {
                let count = pdfcraft_fonts::sfnt::face_count(&bytes);
                for index in 0..count.min(64) {
                    if let Some(face) = pdfcraft_fonts::sfnt::extract_face(&bytes, index) {
                        if let Some(cached) = cache_face(&path, index, &face) {
                            candidates.push((cached, face));
                        }
                    }
                }
            } else {
                candidates.push((path, bytes));
            }
            for (path, bytes) in candidates {
                if pdfcraft_fonts::embedding::validate_outline(&bytes).is_err() {
                    continue;
                }
                if let Ok((family, face)) = pdfcraft_fonts::embedding::names(&bytes) {
                    let key = font_content_key(&bytes);
                    if seen_face_content.insert((face.clone(), key)) {
                        budget = budget.saturating_sub(bytes.len() as u64);
                        files.push(FontFile { path: plain_path(&path), family, face });
                    }
                }
            }
        }
    }
    files.sort_by(|a, b| a.face.cmp(&b.face).then(a.path.cmp(&b.path)));
    files
}

fn font_content_key(bytes: &[u8]) -> (usize, u64) {
    use std::hash::{DefaultHasher, Hasher};
    let mut h = DefaultHasher::new();
    h.write(bytes);
    (bytes.len(), h.finish())
}

/// `path` as a person writes it: resolved roots come back as Windows verbatim paths
/// (`\\?\C:\…`), which read fine but are no name to store in a document's `/Path`.
fn plain_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.len() >= 2 && rest.as_bytes()[1] == b':' => PathBuf::from(rest),
        Some(rest) => PathBuf::from(format!(r"\\?\{}", rest)),
        None => path.to_path_buf(),
    }
}

/// Where repacked collection faces are kept: the app's own cache, never a document folder.
fn cache_dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
    let dir = base.join("PdfCraft").join("font-cache");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// The standalone copy of `path`'s face `index`, written once per (file, face, content).
fn cache_face(path: &Path, index: usize, face: &[u8]) -> Option<PathBuf> {
    use std::hash::{DefaultHasher, Hasher};
    let dir = cache_dir()?;
    let mut h = DefaultHasher::new();
    h.write(path.as_os_str().to_string_lossy().as_bytes());
    h.write_usize(index);
    h.write(face);
    let stem = path.file_stem().and_then(std::ffi::OsStr::to_str).unwrap_or("face");
    let stem: String = stem.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(40).collect();
    let out = dir.join(format!("{stem}-{index}-{:016x}.ttf", h.finish()));
    if out.is_file() {
        return Some(out);
    }
    // Written beside the target and renamed, so a half-written file is never listed.
    let tmp = dir.join(format!("{stem}-{index}-{:016x}.part", h.finish()));
    std::fs::write(&tmp, face).ok()?;
    std::fs::rename(&tmp, &out).ok()?;
    Some(out)
}

fn font_extension(path: &Path) -> bool {
    path.extension().and_then(std::ffi::OsStr::to_str).is_some_and(|e| {
        e.eq_ignore_ascii_case("ttf") || e.eq_ignore_ascii_case("otf") || e.eq_ignore_ascii_case("ttc") || e.eq_ignore_ascii_case("otc")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_linked_font_root_is_scanned_but_descendant_links_are_not() {
        let root = std::env::temp_dir().join(format!("pdfcraft-font-links-{}", std::process::id()));
        let real = root.join("real");
        std::fs::create_dir_all(&real).unwrap();
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts/Inter-Regular.ttf");
        std::fs::copy(&source, real.join("regular.ttf")).unwrap();
        let link = root.join("linked");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        std::os::unix::fs::symlink(&real, real.join("cycle")).unwrap();
        std::os::unix::fs::symlink(source.with_file_name("Inter-Medium.ttf"), real.join("escape.ttf")).unwrap();
        let found = discover(&[link]);
        let expected = real.canonicalize().unwrap().join("regular.ttf");
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found.first().unwrap().face, "Inter-Regular");
        assert_eq!(found.first().unwrap().path, expected);
    }

    #[test]
    fn discovery_keeps_all_valid_faces_within_its_scan_budget() {
        let root = std::env::temp_dir().join(format!("pdfcraft-font-count-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts/Inter-Regular.ttf");
        let bytes = std::fs::read(source).unwrap();
        for id in 0..501u32 {
            let mut font = bytes.clone();
            // Valid standalone fonts with distinct bytes: an unreferenced trailer
            // does not change their tables or embedding licence.
            font.extend_from_slice(&id.to_le_bytes());
            std::fs::write(root.join(format!("font-{id:03}.ttf")), font).unwrap();
        }
        let found = discover_budgeted(std::slice::from_ref(&root), (bytes.len() as u64 + 4) * 501);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(found.len(), 501, "do not silently discard accepted fonts after sorting");
    }

    #[test]
    fn test_discover_deduplicates_non_adjacent_same_content() {
        let root = std::env::temp_dir().join(format!("pdfcraft-font-dedup-test-{}", std::process::id()));
        let dir_a = root.join("a");
        let dir_b = root.join("b");
        let dir_c = root.join("c");
        let _ = std::fs::create_dir_all(&dir_a);
        let _ = std::fs::create_dir_all(&dir_b);
        let _ = std::fs::create_dir_all(&dir_c);

        let inter_reg = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts/Inter-Regular.ttf");
        let inter_med = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts/Inter-Medium.ttf");

        if inter_reg.exists() && inter_med.exists() {
            let _ = std::fs::copy(&inter_reg, dir_a.join("FontA.ttf"));
            let _ = std::fs::copy(&inter_med, dir_b.join("FontB.ttf"));
            let _ = std::fs::copy(&inter_reg, dir_c.join("FontC.ttf"));

            let discovered = discover(std::slice::from_ref(&root));
            let _ = std::fs::remove_dir_all(&root);

            assert_eq!(discovered.len(), 2, "identical content in non-adjacent paths is deduplicated");
            let faces: Vec<&str> = discovered.iter().map(|f| f.face.as_str()).collect();
            assert!(faces.contains(&"Inter-Regular"));
            assert!(faces.contains(&"Inter-Medium"));
        } else {
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn rejected_fonts_do_not_spend_the_budget_and_the_order_is_deterministic() {
        let root = std::env::temp_dir().join(format!("pdfcraft-font-budget-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let fonts = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
        let reg_len = std::fs::metadata(fonts.join("Inter-Regular.ttf")).unwrap().len();
        let med_len = std::fs::metadata(fonts.join("Inter-Medium.ttf")).unwrap().len();

        // An unusable candidate, scanned first (sorted before the real fonts).
        std::fs::write(root.join("00_candidate_invalid.ttf"), vec![0u8; 400_000]).unwrap();
        std::fs::copy(fonts.join("Inter-Regular.ttf"), root.join("01_Inter-Regular.ttf")).unwrap();

        // The budget fits Inter-Regular alone; the rejected file must not use it up first.
        let run1 = discover_budgeted(std::slice::from_ref(&root), reg_len + 10);
        let run2 = discover_budgeted(std::slice::from_ref(&root), reg_len + 10);
        let faces = |run: &[FontFile]| run.iter().map(|f| (f.face.clone(), f.path.clone())).collect::<Vec<_>>();
        assert_eq!(run1.iter().map(|f| f.face.as_str()).collect::<Vec<_>>(), ["Inter-Regular"], "a rejected file spends no budget");
        assert_eq!(faces(&run1), faces(&run2));

        // Accepted fonts do spend it: Inter-Medium no longer fits after Inter-Regular.
        std::fs::copy(fonts.join("Inter-Medium.ttf"), root.join("02_Inter-Medium.ttf")).unwrap();
        let one = discover_budgeted(std::slice::from_ref(&root), reg_len + 10);
        assert_eq!(one.iter().map(|f| f.face.as_str()).collect::<Vec<_>>(), ["Inter-Regular"]);
        let both = discover_budgeted(std::slice::from_ref(&root), reg_len + med_len);
        assert_eq!(both.len(), 2);

        // Reading stops at four times the budget, whatever was rejected.
        for i in 0..4 {
            std::fs::write(root.join(format!("00_unusable_{i}.ttf")), vec![0u8; reg_len as usize]).unwrap();
        }
        let capped = discover_budgeted(std::slice::from_ref(&root), reg_len + 10);
        let _ = std::fs::remove_dir_all(&root);
        assert!(capped.is_empty(), "the read allowance ends the scan before the real fonts");
    }
}
