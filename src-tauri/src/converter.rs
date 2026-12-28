use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use image::GenericImageView;
use lopdf::{Dictionary, Document as LopdfDocument, Object, ObjectId, Stream};

use crate::error::{AppError, AppResult};
use crate::models::{
    BookletBinding, CoverPageMode, FileFormat, FileMetadata, LayoutMode, OddEven, PageSize,
    PrintStyle, WatermarkPosition,
};

const LIBREOFFICE_TIMEOUT_SECS: u64 = 120;
/// Word's first launch/update checks can be slow; give COM export more room.
#[cfg(windows)]
const WORD_TIMEOUT_SECS: u64 = 180;
/// Longest edge (px) kept when embedding images; larger sources are downscaled.
const MAX_IMAGE_EDGE_PX: u32 = 3300;
const PAGE_MARGIN_MM: f32 = 10.0;
/// DPI assumed for the printpdf transform when converting px -> mm.
const EMBED_DPI: f32 = 300.0;

/// Convert any supported input into a PDF ready for printing.
/// PDFs pass through in place; images become a new PDF in `out_dir`;
/// .docx files are converted by headless LibreOffice into a per-index subdir.
pub async fn convert_to_pdf(
    input: &Path,
    out_dir: &Path,
    index: usize,
    page_size: PageSize,
    style: &PrintStyle,
) -> AppResult<PathBuf> {
    if !input.exists() {
        return Err(AppError::NotFound(input.display().to_string()));
    }
    let ext = input.extension().and_then(|e| e.to_str()).unwrap_or("");
    let format = FileFormat::from_extension(ext)
        .ok_or_else(|| AppError::UnsupportedFormat(input.display().to_string()))?;

    let normalized = match format {
        FileFormat::Pdf => {
            validate_pdf(input)?;
            input.to_path_buf()
        }
        FileFormat::Png | FileFormat::Jpeg => {
            let input = input.to_path_buf();
            let out_dir = out_dir.to_path_buf();
            let input_display = input.display().to_string();
            tokio::task::spawn_blocking(move || convert_image_blocking(&input, &out_dir, index, page_size))
                .await
                .map_err(|e| AppError::Conversion {
                    path: input_display,
                    reason: format!("image conversion task failed: {e}"),
                })??
        }
        FileFormat::Docx => convert_docx(input, out_dir, index).await?,
    };

    if needs_transform(style) {
        transform_pdf(&normalized, out_dir, index, page_size, style, input)
    } else {
        Ok(normalized)
    }
}

fn needs_transform(style: &PrintStyle) -> bool {
    !style.page_range.trim().is_empty()
        || style.odd_even != OddEven::All
        || style.reverse_pages
        || style.skip_repeated_pages
        || style.remove_blank_pages
        || style.layout != LayoutMode::Normal
        || style.cover_page != CoverPageMode::None
        || style.extra_empty_even_page
        || style.cut_marks
        || !style.watermark_text.trim().is_empty()
        || style.page_numbers
}

fn validate_pdf(path: &Path) -> AppResult<()> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut head = [0u8; 1024];
    let n = file.read(&mut head)?;
    if n == 0 {
        return Err(AppError::InvalidPdf(path.display().to_string()));
    }
    let window = &head[..n];
    let found = window.windows(5).any(|w| w == b"%PDF-");
    if !found {
        return Err(AppError::InvalidPdf(path.display().to_string()));
    }
    Ok(())
}

/// Extract display metadata (size, pages, page/image dimensions) at add time.
/// Bestâ€‘effort: failures yield partial metadata rather than rejecting the file.
pub fn extract_metadata(path: &Path, format: FileFormat) -> FileMetadata {
    let mut meta = FileMetadata {
        file_size_bytes: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
        ..Default::default()
    };
    match format {
        FileFormat::Pdf => {
            if let Ok(doc) = LopdfDocument::load(path) {
                meta.page_count = Some(doc.get_pages().len() as u32);
                if let Some(&first_page) = doc.get_pages().values().next() {
                    if let Some([x1, y1, x2, y2]) = page_box(&doc, first_page) {
                        meta.page_width_mm = Some((x2 - x1) * 25.4 / 72.0);
                        meta.page_height_mm = Some((y2 - y1) * 25.4 / 72.0);
                    }
                }
            }
        }
        FileFormat::Png | FileFormat::Jpeg => {
            meta.page_count = Some(1);
            if let Ok(reader) = image::ImageReader::open(path) {
                if let Ok((w, h)) = reader.into_dimensions() {
                    meta.image_width_px = Some(w);
                    meta.image_height_px = Some(h);
                }
            }
        }
        FileFormat::Docx => {
            meta.page_count = docx_cached_page_count(path);
        }
    }
    meta
}

fn docx_cached_page_count(path: &Path) -> Option<u32> {
    let file = std::fs::File::open(path).ok()?;
    let mut archive = zip::ZipArchive::new(file).ok()?;
    let mut app_xml = archive.by_name("docProps/app.xml").ok()?;
    let mut text = String::new();
    app_xml.read_to_string(&mut text).ok()?;
    let start = text.find("<Pages>")? + "<Pages>".len();
    let rest = &text[start..];
    let end = rest.find('<')?;
    rest[..end].trim().parse::<u32>().ok()
}

fn object_to_f32(object: &Object) -> Option<f32> {
    match object {
        Object::Integer(i) => Some(*i as f32),
        Object::Real(r) => Some(*r),
        _ => None,
    }
}

fn mb_to_pt(mm: f32) -> f32 {
    mm * 72.0 / 25.4
}

/// Effective MediaBox (points) of a page, walking up the Pages tree.
fn page_box(doc: &LopdfDocument, page_id: ObjectId) -> Option<[f32; 4]> {
    let mut current = Some(page_id);
    let mut seen = HashSet::new();
    while let Some(id) = current {
        if !seen.insert(id) {
            break;
        }
        let dict = doc.get_dictionary(id).ok()?;
        if let Ok(media_box) = dict.get(b"MediaBox") {
            let resolved = doc.dereference(media_box).map(|(_, o)| o).unwrap_or(media_box);
            if let Object::Array(items) = resolved {
                let nums: Option<Vec<f32>> = items.iter().map(object_to_f32).collect();
                if let Some(nums) = nums {
                    if nums.len() == 4 {
                        return Some([nums[0], nums[1], nums[2], nums[3]]);
                    }
                }
            }
        }
        current = dict.get(b"Parent").and_then(Object::as_reference).ok();
    }
    None
}

/// Parse a 2Printerâ€‘style page range (`1,3-5,10-last`, `last1`, descending
/// ranges allowed) against a document's page total. Returns 1â€‘based pages.
pub fn parse_page_range(spec: &str, total: u32) -> Result<Vec<u32>, String> {
    if total == 0 {
        return Err("document has no pages".to_string());
    }
    fn endpoint(token: &str, total: u32) -> Result<u32, String> {
        let token = token.trim().to_ascii_lowercase();
        let value: i64 = if token == "last" {
            total as i64
        } else if let Some(rest) = token.strip_prefix("last") {
            let back: i64 = rest
                .parse()
                .map_err(|_| format!("invalid page token '{token}'"))?;
            total as i64 - back
        } else {
            token
                .parse::<i64>()
                .map_err(|_| format!("invalid page token '{token}'"))?
        };
        if value < 1 || value > total as i64 {
            Err(format!("page {value} is out of range 1-{total}"))
        } else {
            Ok(value as u32)
        }
    }

    let mut pages = Vec::new();
    for part in spec.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((a, b)) = part.split_once('-') {
            let start = endpoint(a, total)?;
            let end = endpoint(b, total)?;
            if start <= end {
                pages.extend(start..=end);
            } else {
                let mut p = start;
                loop {
                    pages.push(p);
                    if p == end {
                        break;
                    }
                    p -= 1;
                }
            }
        } else {
            pages.push(endpoint(part, total)?);
        }
    }
    if pages.is_empty() {
        Err(format!("no pages selected by '{spec}'"))
    } else {
        Ok(pages)
    }
}

pub fn select_pages(
    spec: &str,
    odd_even: OddEven,
    reverse: bool,
    skip_repeated: bool,
    total: u32,
) -> Result<Vec<u32>, String> {
    let mut pages = if spec.trim().is_empty() {
        (1..=total).collect::<Vec<u32>>()
    } else {
        parse_page_range(spec, total)?
    };
    pages.retain(|p| match odd_even {
        OddEven::All => true,
        OddEven::Odd => p % 2 == 1,
        OddEven::Even => p % 2 == 0,
    });
    if skip_repeated {
        let mut seen = HashSet::new();
        pages.retain(|p| seen.insert(*p));
    }
    if reverse {
        pages.reverse();
    }
    if pages.is_empty() {
        Err("page selection is empty".to_string())
    } else {
        Ok(pages)
    }
}

fn sanitize_stem(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let cleaned: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    if cleaned.is_empty() {
        "file".to_string()
    } else {
        cleaned
    }
}

// ---------------------------------------------------------------------------
// PDF transforms: page subsetting, Nâ€‘up / booklet imposition, cover pages.
// Implemented directly on lopdf objects: selected pages are imported into a
// fresh document (as whole pages, or as Form XObjects placed on sheets).
// ---------------------------------------------------------------------------

fn conv_err_for(path: &Path, reason: impl std::fmt::Display) -> AppError {
    AppError::Conversion {
        path: path.display().to_string(),
        reason: reason.to_string(),
    }
}

fn new_lopdf_doc() -> (LopdfDocument, ObjectId) {
    let mut doc = LopdfDocument::with_version("1.7");
    let pages_id = doc.new_object_id();
    let mut pages = Dictionary::new();
    pages.set("Type", "Pages");
    pages.set("Kids", Object::Array(vec![]));
    pages.set("Count", Object::Integer(0));
    pages.set(
        "MediaBox",
        Object::Array(vec![
            Object::Integer(0),
            Object::Integer(0),
            Object::Integer(612),
            Object::Integer(792),
        ]),
    );
    doc.set_object(pages_id, Object::Dictionary(pages));
    let mut catalog = Dictionary::new();
    catalog.set("Type", "Catalog");
    catalog.set("Pages", pages_id);
    let catalog_id = doc.add_object(catalog);
    doc.trailer.set("Root", catalog_id);
    (doc, pages_id)
}

fn append_page(doc: &mut LopdfDocument, pages_id: ObjectId, page_id: ObjectId, count: &mut u32) {
    if let Ok(pages) = doc.get_object_mut(pages_id).and_then(Object::as_dict_mut) {
        if let Ok(kids) = pages.get_mut(b"Kids").and_then(Object::as_array_mut) {
            kids.push(Object::Reference(page_id));
        }
        *count += 1;
        pages.set("Count", Object::Integer(*count as i64));
    }
}

fn pdf_text_hex(text: &str) -> String {
    let (encoded, _, _) = encoding_rs::WINDOWS_1252.encode(text);
    let mut out = String::with_capacity(encoded.len() * 2 + 2);
    out.push('<');
    for byte in encoded.iter() {
        out.push_str(&format!("{byte:02X}"));
    }
    out.push('>');
    out
}

fn parse_hex_color(value: &str) -> (f32, f32, f32) {
    let bytes = value.trim().trim_start_matches('#').as_bytes();
    if bytes.len() != 6 {
        return (0.0, 0.0, 0.0);
    }
    let parse = |offset: usize| {
        u8::from_str_radix(
            std::str::from_utf8(&bytes[offset..offset + 2]).unwrap_or("00"),
            16,
        )
        .unwrap_or(0) as f32
            / 255.0
    };
    (parse(0), parse(2), parse(4))
}

/// Add a text page (cover/report style) to a document being built.
fn make_text_page(
    doc: &mut LopdfDocument,
    pages_id: ObjectId,
    count: &mut u32,
    width_pt: f32,
    height_pt: f32,
    lines: &[String],
) {
    let mut font = Dictionary::new();
    font.set("Type", "Font");
    font.set("Subtype", "Type1");
    font.set("BaseFont", "Helvetica");
    font.set("Encoding", "WinAnsiEncoding");
    let font_id = doc.add_object(font);
    let mut font_map = Dictionary::new();
    font_map.set("F1", font_id);
    let mut resources = Dictionary::new();
    resources.set("Font", font_map);
    let resources_id = doc.add_object(resources);

    let mut content = String::new();
    if !lines.is_empty() {
        let top = height_pt - 96.0;
        content.push_str(&format!("BT /F1 20 Tf 72 {top} Td "));
        let mut first = true;
        for line in lines {
            if first {
                content.push_str(&format!("{} Tj", pdf_text_hex(line)));
                first = false;
            } else {
                content.push_str(&format!(" 0 -28 Td {} Tj", pdf_text_hex(line)));
            }
        }
        content.push_str(" ET");
    }
    let content_id = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));

    let mut page = Dictionary::new();
    page.set("Type", "Page");
    page.set("Parent", pages_id);
    page.set("Contents", content_id);
    page.set("Resources", resources_id);
    page.set(
        "MediaBox",
        Object::Array(vec![
            Object::Integer(0),
            Object::Integer(0),
            Object::Real(width_pt),
            Object::Real(height_pt),
        ]),
    );
    let page_id = doc.add_object(page);
    append_page(doc, pages_id, page_id, count);
}

/// Write a simple multiâ€‘page text PDF (used for the printed report page).
pub fn make_text_pdf(path: &Path, lines: &[String], page_size: PageSize) -> AppResult<PathBuf> {
    let (w_mm, h_mm) = page_size.dimensions_mm();
    let (w_pt, h_pt) = (mb_to_pt(w_mm), mb_to_pt(h_mm));
    let (doc, pages_id) = new_lopdf_doc();
    let mut doc = doc;
    let mut count = 0u32;
    let wrapped: Vec<String> = lines
        .iter()
        .flat_map(|line| {
            if line.is_empty() {
                vec![String::new()]
            } else {
                line.chars()
                    .collect::<Vec<_>>()
                    .chunks(88)
                    .map(|c| c.iter().collect::<String>())
                    .collect()
            }
        })
        .collect();
    let chunks: Vec<&[String]> = if wrapped.is_empty() {
        vec![&[]]
    } else {
        wrapped.chunks(36).collect()
    };
    for chunk in chunks {
        make_text_page(&mut doc, pages_id, &mut count, w_pt, h_pt, chunk);
    }
    doc.save(path)
        .map_err(|e| conv_err_for(path, format!("writing text PDF: {e}")))?;
    Ok(path.to_path_buf())
}

fn remap_value(
    src: &LopdfDocument,
    dst: &mut LopdfDocument,
    value: &Object,
    memo: &mut HashMap<ObjectId, ObjectId>,
) -> AppResult<Object> {
    match value {
        Object::Reference(id) => Ok(Object::Reference(remap_object(src, dst, *id, memo)?)),
        Object::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(remap_value(src, dst, item, memo)?);
            }
            Ok(Object::Array(out))
        }
        Object::Dictionary(dict) => {
            let mut out = Dictionary::new();
            for (key, val) in dict.iter() {
                out.set(key.clone(), remap_value(src, dst, val, memo)?);
            }
            Ok(Object::Dictionary(out))
        }
        Object::Stream(stream) => {
            let mut dict = Dictionary::new();
            for (key, val) in stream.dict.iter() {
                dict.set(key.clone(), remap_value(src, dst, val, memo)?);
            }
            Ok(Object::Stream(Stream::new(dict, stream.content.clone())))
        }
        other => Ok(other.clone()),
    }
}

fn remap_object(
    src: &LopdfDocument,
    dst: &mut LopdfDocument,
    id: ObjectId,
    memo: &mut HashMap<ObjectId, ObjectId>,
) -> AppResult<ObjectId> {
    if let Some(existing) = memo.get(&id) {
        return Ok(*existing);
    }
    let new_id = dst.new_object_id();
    memo.insert(id, new_id);
    let source_path = Path::new("<pdf>");
    let obj = src
        .get_object(id)
        .map_err(|e| conv_err_for(source_path, format!("importing PDF object: {e}")))?;
    let remapped = remap_value(src, dst, obj, memo)?;
    dst.set_object(new_id, remapped);
    Ok(new_id)
}

/// The effective Resources object of a page (own or inherited), imported.
fn import_resources(
    src: &LopdfDocument,
    dst: &mut LopdfDocument,
    page_id: ObjectId,
    memo: &mut HashMap<ObjectId, ObjectId>,
) -> AppResult<Option<ObjectId>> {
    let mut current = Some(page_id);
    let mut seen = HashSet::new();
    while let Some(id) = current {
        if !seen.insert(id) {
            break;
        }
        let dict = match src.get_dictionary(id) {
            Ok(d) => d.clone(),
            Err(_) => break,
        };
        if dict.has(b"Resources") {
            if let Ok(resources) = dict.get(b"Resources") {
                let remapped = remap_value(src, dst, resources, memo)?;
                return Ok(Some(match remapped {
                    Object::Reference(rid) => rid,
                    other => dst.add_object(other),
                }));
            }
        }
        current = dict.get(b"Parent").and_then(Object::as_reference).ok();
    }
    Ok(None)
}

fn normalized_dict_entry(
    src: &LopdfDocument,
    dst: &mut LopdfDocument,
    page_id: ObjectId,
    key: &[u8],
    memo: &mut HashMap<ObjectId, ObjectId>,
) -> AppResult<Option<Object>> {
    let mut current = Some(page_id);
    let mut seen = HashSet::new();
    while let Some(id) = current {
        if !seen.insert(id) {
            break;
        }
        let dict = match src.get_dictionary(id) {
            Ok(d) => d.clone(),
            Err(_) => break,
        };
        if dict.has(key) {
            if let Ok(value) = dict.get(key) {
                return Ok(Some(remap_value(src, dst, value, memo)?));
            }
        }
        current = dict.get(b"Parent").and_then(Object::as_reference).ok();
    }
    Ok(None)
}

/// Import a source page as a full page of the new document.
fn import_page_as_page(
    dst: &mut LopdfDocument,
    src: &LopdfDocument,
    page_id: ObjectId,
    pages_id: ObjectId,
) -> AppResult<ObjectId> {
    let new_id = dst.new_object_id();
    let mut memo: HashMap<ObjectId, ObjectId> = HashMap::new();
    memo.insert(page_id, new_id); // page selfâ€‘references (annots) map here
    let src_dict = src
        .get_dictionary(page_id)
        .map_err(|e| conv_err_for(Path::new("<pdf>"), format!("reading page: {e}")))?
        .clone();
    let mut nd = Dictionary::new();
    for (key, val) in src_dict.iter() {
        if key.as_slice() == b"Parent" {
            continue;
        }
        nd.set(key.clone(), remap_value(src, dst, val, &mut memo)?);
    }
    nd.set("Type", "Page");
    nd.set("Parent", pages_id);
    if !nd.has(b"Resources") {
        if let Some(rid) = import_resources(src, dst, page_id, &mut memo)? {
            nd.set("Resources", rid);
        }
    }
    if !nd.has(b"MediaBox") {
        if let Some(media_box) = normalized_dict_entry(src, dst, page_id, b"MediaBox", &mut memo)? {
            nd.set("MediaBox", media_box);
        }
    }
    dst.set_object(new_id, Object::Dictionary(nd));
    Ok(new_id)
}

/// Import a source page as a Form XObject; returns (id, mediabox in points).
fn import_page_as_form(
    dst: &mut LopdfDocument,
    src: &LopdfDocument,
    page_id: ObjectId,
) -> AppResult<(ObjectId, [f32; 4])> {
    let source_path = Path::new("<pdf>");
    let mediabox = page_box(src, page_id)
        .ok_or_else(|| conv_err_for(source_path, "source page has no MediaBox"))?;
    let mut memo: HashMap<ObjectId, ObjectId> = HashMap::new();
    let resources_id = import_resources(src, dst, page_id, &mut memo)?;
    let content = src
        .get_page_content(page_id)
        .map_err(|e| conv_err_for(source_path, format!("reading page content: {e}")))?;
    let mut dict = Dictionary::new();
    dict.set("Type", "XObject");
    dict.set("Subtype", "Form");
    dict.set(
        "BBox",
        Object::Array(
            mediabox
                .iter()
                .map(|v| Object::Real(*v))
                .collect::<Vec<_>>(),
        ),
    );
    dict.set(
        "Matrix",
        Object::Array(vec![
            Object::Integer(1),
            Object::Integer(0),
            Object::Integer(0),
            Object::Integer(1),
            Object::Integer(0),
            Object::Integer(0),
        ]),
    );
    if let Some(rid) = resources_id {
        dict.set("Resources", rid);
    }
    let form_id = dst.add_object(Stream::new(dict, content));
    Ok((form_id, mediabox))
}

fn sheet_size_pt(
    style: &PrintStyle,
    page_size: PageSize,
    fallback: Option<[f32; 4]>,
) -> (f32, f32) {
    if let Some((w_mm, h_mm)) = style.paper.dimensions_mm() {
        return (mb_to_pt(w_mm), mb_to_pt(h_mm));
    }
    if let Some([x1, y1, x2, y2]) = fallback {
        return (x2 - x1, y2 - y1);
    }
    let (w_mm, h_mm) = page_size.dimensions_mm();
    (mb_to_pt(w_mm), mb_to_pt(h_mm))
}

fn is_blank_page(src: &LopdfDocument, page_id: ObjectId) -> bool {
    let Ok(bytes) = src.get_page_content(page_id) else {
        return false;
    };
    bytes.iter().all(|b| b.is_ascii_whitespace())
}

/// Wrap text into lines of at most `max_chars` characters.
/// Keeps explicit newlines. Splits words that are longer than a full line.
fn wrap_text_lines(text: &str, max_chars: usize) -> Vec<String> {
    let max_chars = max_chars.max(1);
    let mut out: Vec<String> = Vec::new();
    for para in text.split('\n') {
        let mut line = String::new();
        for word in para.split_whitespace() {
            let mut w = word.to_string();
            while w.chars().count() > max_chars {
                if !line.is_empty() {
                    out.push(std::mem::take(&mut line));
                }
                let split_at = w
                    .char_indices()
                    .nth(max_chars)
                    .map(|(i, _)| i)
                    .unwrap_or(w.len());
                out.push(w[..split_at].to_string());
                w = w[split_at..].to_string();
            }
            if w.is_empty() {
                continue;
            }
            let w_len = w.chars().count();
            if line.is_empty() {
                line = w;
            } else if line.chars().count() + 1 + w_len <= max_chars {
                line.push(' ');
                line.push_str(&w);
            } else {
                out.push(std::mem::take(&mut line));
                line = w;
            }
        }
        out.push(line);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

fn build_overlay_commands(
    pw: f32,
    ph: f32,
    page_num: usize,
    total_pages: usize,
    filename: &str,
    style: &PrintStyle,
    page_number_slots: Option<&[(f32, f32, f32, f32, u32, u32)]>,
) -> (String, bool) {
    let mut ops = String::new();
    let mut needs_font = false;

    if style.cut_marks {
        let inset = 12.0f32;
        let len = 10.0f32;
        ops.push_str("q 0.5 w 0.3 G ");
        // Bottom-left
        ops.push_str(&format!("{inset:.2} {inset:.2} m {:.2} {inset:.2} l S ", inset + len));
        ops.push_str(&format!("{inset:.2} {inset:.2} m {inset:.2} {:.2} l S ", inset + len));
        // Bottom-right
        ops.push_str(&format!("{:.2} {inset:.2} m {:.2} {inset:.2} l S ", pw - inset, pw - inset - len));
        ops.push_str(&format!("{:.2} {inset:.2} m {:.2} {:.2} l S ", pw - inset, pw - inset, inset + len));
        // Top-left
        ops.push_str(&format!("{inset:.2} {:.2} m {:.2} {:.2} l S ", ph - inset, inset + len, ph - inset));
        ops.push_str(&format!("{inset:.2} {:.2} m {inset:.2} {:.2} l S ", ph - inset, ph - inset - len));
        // Top-right
        ops.push_str(&format!("{:.2} {:.2} m {:.2} {:.2} l S ", pw - inset, ph - inset, pw - inset - len, ph - inset));
        ops.push_str(&format!("{:.2} {:.2} m {:.2} {:.2} l S ", pw - inset, ph - inset, pw - inset, ph - inset - len));
        ops.push_str("Q\n");
    }

    let raw_wm = style.watermark_text.trim();
    if !raw_wm.is_empty() {
        needs_font = true;
        let text = raw_wm
            .replace("{page}", &page_num.to_string())
            .replace("{total}", &total_pages.to_string())
            .replace("{filename}", filename);
        let opacity = (style.watermark_opacity.clamp(10, 100) as f32) / 100.0;
        let (red, green, blue) = parse_hex_color(&style.watermark_color);
        let fill_red = (1.0 - opacity * (1.0 - red)).clamp(0.1, 1.0);
        let fill_green = (1.0 - opacity * (1.0 - green)).clamp(0.1, 1.0);
        let fill_blue = (1.0 - opacity * (1.0 - blue)).clamp(0.1, 1.0);
        let est_char_w = 0.52f32;
        let margin = style.watermark_margin_mm.map(mb_to_pt).unwrap_or(24.0).max(0.0);
        match style.watermark_position {
            WatermarkPosition::Diagonal => {
                // Shrink the font so a long watermark stays on the page.
                let base_font = (pw.min(ph) / 10.0).clamp(24.0, 56.0);
                let angle = 0.65f32; // ~37 deg
                let cos = angle.cos();
                let sin = angle.sin();
                let usable_w = ((pw - 2.0 * margin) / cos).max(20.0);
                let usable_h = ((ph - 2.0 * margin) / sin).max(20.0);
                let max_len = usable_w.min(usable_h);
                let natural_len = (text.chars().count() as f32) * base_font * est_char_w;
                let font_size = if natural_len > max_len {
                    (base_font * max_len / natural_len).max(6.0)
                } else {
                    base_font
                };
                let text_w = ((text.chars().count() as f32) * font_size * est_char_w).min(max_len);
                let cx = pw / 2.0 - (text_w / 2.0) * cos;
                let cy = ph / 2.0 - (text_w / 2.0) * sin;
                let encoded = pdf_text_hex(&text);
                ops.push_str(&format!(
                    "q {fill_red:.2} {fill_green:.2} {fill_blue:.2} rg BT /Fwm {font_size:.1} Tf {cos:.4} {sin:.4} {nsin:.4} {cos:.4} {cx:.2} {cy:.2} Tm {encoded} Tj ET Q\n",
                    nsin = -sin
                ));
            }
            pos => {
                // Wrap long text into lines that fit between the page margins.
                let avail_w = (pw - 2.0 * margin).max(20.0);
                let avail_h = (ph - 2.0 * margin).max(20.0);
                let mut font_size = 11.0f32;
                let (lines, line_h) = loop {
                    let max_chars = ((avail_w / (font_size * est_char_w)).floor() as usize).max(1);
                    let lines = wrap_text_lines(&text, max_chars);
                    let line_h = font_size * 1.25;
                    let block_h = line_h * lines.len() as f32;
                    if block_h <= avail_h || font_size <= 6.0 {
                        break (lines, line_h);
                    }
                    font_size -= 0.5;
                };
                let is_top = matches!(
                    pos,
                    WatermarkPosition::TopLeft
                        | WatermarkPosition::TopCenter
                        | WatermarkPosition::TopRight
                );
                for (i, line) in lines.iter().enumerate() {
                    if line.is_empty() {
                        continue;
                    }
                    let line_w = (line.chars().count() as f32) * font_size * est_char_w;
                    let x = match pos {
                        WatermarkPosition::TopLeft | WatermarkPosition::BottomLeft => margin,
                        WatermarkPosition::TopCenter | WatermarkPosition::BottomCenter => {
                            ((pw - line_w) / 2.0).max(margin)
                        }
                        WatermarkPosition::TopRight | WatermarkPosition::BottomRight => {
                            (pw - margin - line_w).max(margin)
                        }
                        WatermarkPosition::Diagonal => margin,
                    };
                    let y = if is_top {
                        ph - margin - font_size - (i as f32) * line_h
                    } else {
                        // Stack lines upward from the bottom margin.
                        margin + ((lines.len() - 1 - i) as f32) * line_h
                    };
                    let encoded = pdf_text_hex(line);
                    ops.push_str(&format!(
                        "q {fill_red:.2} {fill_green:.2} {fill_blue:.2} rg BT /Fwm {font_size:.1} Tf {x:.2} {y:.2} Td {encoded} Tj ET Q\n"
                    ));
                }
            }
        }
    }

    if style.page_numbers {
        needs_font = true;
        let number_entries: Vec<(u32, u32, Option<(f32, f32, f32, f32)>)> =
            if let Some(slots) = page_number_slots {
                slots
                    .iter()
                    .map(|(x, y, w, h, page, total)| {
                        (*page, *total, Some((*x, *y, *w, *h)))
                    })
                    .collect()
            } else {
                vec![(page_num as u32, total_pages as u32, None)]
            };

        for (page, total, bounds) in number_entries {
            let logical = page.saturating_add(style.page_number_start.saturating_sub(1));
            let text = style
                .page_number_format
                .replace("{page}", &logical.to_string())
                .replace("{total}", &total.to_string())
                .replace("{filename}", filename);
            if text.trim().is_empty() {
                continue;
            }
            let encoded = pdf_text_hex(&text);
            let font_size = 10.0f32;
            let est_char_w = 0.52f32;
            let text_w = (text.chars().count() as f32) * font_size * est_char_w;
            let margin = style.page_number_margin_mm.map(mb_to_pt).unwrap_or(24.0).max(0.0);
            let gray = 0.15f32;
            let (bounds_x, bounds_y, bounds_w, bounds_h) =
                bounds.unwrap_or((0.0, 0.0, pw, ph));
            let (x, y) = match style.page_number_position {
                WatermarkPosition::TopLeft => (
                    (bounds_x + margin).min(bounds_x + bounds_w - margin),
                    bounds_y + bounds_h - margin - font_size,
                ),
                WatermarkPosition::TopCenter | WatermarkPosition::Diagonal => (
                    (bounds_x + (bounds_w - text_w) / 2.0)
                        .max(bounds_x + margin)
                        .min(bounds_x + bounds_w - margin - text_w),
                    bounds_y + bounds_h - margin - font_size,
                ),
                WatermarkPosition::TopRight => (
                    (bounds_x + bounds_w - margin - text_w)
                        .max(bounds_x + margin)
                        .min(bounds_x + bounds_w - margin),
                    bounds_y + bounds_h - margin - font_size,
                ),
                WatermarkPosition::BottomLeft => (
                    (bounds_x + margin).min(bounds_x + bounds_w - margin),
                    bounds_y + margin,
                ),
                WatermarkPosition::BottomCenter => (
                    (bounds_x + (bounds_w - text_w) / 2.0)
                        .max(bounds_x + margin)
                        .min(bounds_x + bounds_w - margin - text_w),
                    bounds_y + margin,
                ),
                WatermarkPosition::BottomRight => (
                    (bounds_x + bounds_w - margin - text_w)
                        .max(bounds_x + margin)
                        .min(bounds_x + bounds_w - margin),
                    bounds_y + margin,
                ),
            };
            ops.push_str(&format!(
                "q {gray:.2} g BT /Fwm {font_size:.1} Tf {x:.2} {y:.2} Td {encoded} Tj ET Q\n"
            ));
        }
    }

    (ops, needs_font)
}

fn apply_overlay_to_page(doc: &mut LopdfDocument, page_id: ObjectId, overlay: &str, add_font: bool) {
    if overlay.is_empty() {
        return;
    }
    let font_id = if add_font {
        let mut font = Dictionary::new();
        font.set("Type", "Font");
        font.set("Subtype", "Type1");
        font.set("BaseFont", "Helvetica-Bold");
        font.set("Encoding", "WinAnsiEncoding");
        Some(doc.add_object(font))
    } else {
        None
    };

    let overlay_stream_id = doc.add_object(Stream::new(Dictionary::new(), overlay.as_bytes().to_vec()));
    let wrap_q_id = doc.add_object(Stream::new(Dictionary::new(), b"q\n".to_vec()));
    let wrap_end_id = doc.add_object(Stream::new(Dictionary::new(), b"\nQ\n".to_vec()));

    let existing_contents = doc
        .get_dictionary(page_id)
        .ok()
        .and_then(|d| d.get(b"Contents").ok())
        .cloned();

    let mut new_contents = vec![Object::Reference(wrap_q_id)];
    match existing_contents {
        Some(Object::Reference(id)) => new_contents.push(Object::Reference(id)),
        Some(Object::Array(arr)) => new_contents.extend(arr),
        _ => {}
    }
    new_contents.push(Object::Reference(wrap_end_id));
    new_contents.push(Object::Reference(overlay_stream_id));

    if let Some(fid) = font_id {
        let res_ref = doc
            .get_dictionary(page_id)
            .ok()
            .and_then(|d| d.get(b"Resources").ok())
            .and_then(|o| o.as_reference().ok());
        if let Some(rid) = res_ref {
            if let Ok(Object::Dictionary(res_dict)) = doc.get_object_mut(rid) {
                let font_ref = res_dict.get(b"Font").ok().and_then(|o| o.as_reference().ok());
                if let Some(frid) = font_ref {
                    if let Ok(Object::Dictionary(fdict)) = doc.get_object_mut(frid) {
                        fdict.set("Fwm", fid);
                    }
                } else if let Ok(Object::Dictionary(fdict)) = res_dict.get_mut(b"Font") {
                    fdict.set("Fwm", fid);
                } else {
                    let mut fdict = Dictionary::new();
                    fdict.set("Fwm", fid);
                    res_dict.set("Font", fdict);
                }
            }
        } else {
            let mut fdict = Dictionary::new();
            fdict.set("Fwm", fid);
            let mut res_dict = Dictionary::new();
            res_dict.set("Font", fdict);
            let rid = doc.add_object(res_dict);
            if let Ok(Object::Dictionary(pdict)) = doc.get_object_mut(page_id) {
                pdict.set("Resources", rid);
            }
        }
    }

    if let Ok(Object::Dictionary(pdict)) = doc.get_object_mut(page_id) {
        pdict.set("Contents", Object::Array(new_contents));
    }
}

/// Apply page selection / layout / cover transforms, producing a new PDF.
fn transform_pdf(
    normalized: &Path,
    out_dir: &Path,
    index: usize,
    page_size: PageSize,
    style: &PrintStyle,
    original_input: &Path,
) -> AppResult<PathBuf> {
    let fail = |reason: String| AppError::Conversion {
        path: original_input.display().to_string(),
        reason,
    };
    let src = LopdfDocument::load(normalized)
        .map_err(|e| fail(format!("could not read normalised PDF for page transforms: {e}")))?;
    let pages_map = src.get_pages();
    let total = pages_map.len() as u32;
    if total == 0 {
        return Err(fail("document has no pages".to_string()));
    }
    let selected_numbers = select_pages(
        &style.page_range,
        style.odd_even,
        style.reverse_pages,
        style.skip_repeated_pages,
        total,
    )
    .map_err(|e| fail(format!("invalid page selection: {e}")))?;
    let mut selected_ids: Vec<ObjectId> = selected_numbers
        .iter()
        .filter_map(|n| pages_map.get(n).copied())
        .collect();

    if style.remove_blank_pages {
        selected_ids.retain(|id| !is_blank_page(&src, *id));
        if selected_ids.is_empty() {
            return Err(fail("all pages were blank".to_string()));
        }
    }

    let first_box = selected_ids.first().and_then(|id| page_box(&src, *id));
    let (mut out_doc, out_pages_id) = new_lopdf_doc();
    let mut count = 0u32;
    let mut content_page_ids: Vec<ObjectId> = Vec::new();
    let mut booklet_number_sheets: Vec<Vec<Option<u32>>> = Vec::new();

    // Cover page (merged once per document; perâ€‘copy covers are out of scope).
    if style.cover_page != CoverPageMode::None {
        let (mut sw, mut sh) = sheet_size_pt(style, page_size, first_box);
        if style.layout != LayoutMode::Normal && sw < sh {
            std::mem::swap(&mut sw, &mut sh);
        }
        let lines: Vec<String> = match style.cover_page {
            CoverPageMode::Filename => {
                let folder = original_input
                    .parent()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                vec![
                    original_input
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    folder,
                ]
            }
            _ => Vec::new(),
        };
        make_text_page(&mut out_doc, out_pages_id, &mut count, sw, sh, &lines);
    }

    match style.layout {
        LayoutMode::Normal => {
            for page_id in &selected_ids {
                let imported = import_page_as_page(&mut out_doc, &src, *page_id, out_pages_id)
                    .map_err(|e| fail(format!("{e}")))?;
                append_page(&mut out_doc, out_pages_id, imported, &mut count);
                content_page_ids.push(imported);
            }
        }
        LayoutMode::NUp | LayoutMode::Booklet => {
            let (cols, rows) = if style.layout == LayoutMode::Booklet {
                (2u32, 1u32)
            } else {
                (style.layout_cols.max(1), style.layout_rows.max(1))
            };
            let (mut sheet_w, mut sheet_h) = sheet_size_pt(style, page_size, first_box);
            if sheet_w < sheet_h {
                std::mem::swap(&mut sheet_w, &mut sheet_h); // landscape sheets
            }
            // Ordered (left,right) slot pairs per sheet.
            let mut sheets: Vec<Vec<Option<ObjectId>>> = Vec::new();
            if style.layout == LayoutMode::Booklet {
                let mut padded: Vec<Option<ObjectId>> =
                    selected_ids.iter().map(|id| Some(*id)).collect();
                let mut padded_numbers: Vec<Option<u32>> = selected_ids
                    .iter()
                    .enumerate()
                    .map(|(i, _)| Some(i as u32 + 1))
                    .collect();
                while padded.len() % 4 != 0 {
                    padded.push(None);
                    padded_numbers.push(None);
                }
                // Rightâ€‘binding reverses the sheet sequence.
                let sheet_count = padded.len() / 4;
                for s in 0..sheet_count {
                    let front_left = padded[padded.len() - 1 - 2 * s];
                    let front_right = padded[2 * s];
                    let back_left = padded[2 * s + 1];
                    let back_right = padded[padded.len() - 2 - 2 * s];
                    let front_left_num = padded_numbers[padded_numbers.len() - 1 - 2 * s];
                    let front_right_num = padded_numbers[2 * s];
                    let back_left_num = padded_numbers[2 * s + 1];
                    let back_right_num = padded_numbers[padded_numbers.len() - 2 - 2 * s];
                    let (fl, fr, bl, br) = match style.booklet_binding {
                        BookletBinding::Left => (front_left, front_right, back_left, back_right),
                        BookletBinding::Right => (front_right, front_left, back_right, back_left),
                    };
                    let (fl_num, fr_num, bl_num, br_num) = match style.booklet_binding {
                        BookletBinding::Left => (
                            front_left_num,
                            front_right_num,
                            back_left_num,
                            back_right_num,
                        ),
                        BookletBinding::Right => (
                            front_right_num,
                            front_left_num,
                            back_right_num,
                            back_left_num,
                        ),
                    };
                    sheets.push(vec![fl, fr]);
                    sheets.push(vec![bl, br]);
                    booklet_number_sheets.push(vec![fl_num, fr_num]);
                    booklet_number_sheets.push(vec![bl_num, br_num]);
                }
            } else {
                let per_sheet = (cols * rows) as usize;
                for chunk in selected_ids.chunks(per_sheet) {
                    let mut slots: Vec<Option<ObjectId>> =
                        chunk.iter().map(|id| Some(*id)).collect();
                    while slots.len() < per_sheet {
                        slots.push(None);
                    }
                    sheets.push(slots);
                }
            }

            let margin_t = style.margin_top_mm.map(mb_to_pt).unwrap_or(36.0).max(0.0);
            let margin_b = style.margin_bottom_mm.map(mb_to_pt).unwrap_or(36.0).max(0.0);
            let margin_l = style.margin_left_mm.map(mb_to_pt).unwrap_or(36.0).max(0.0);
            let margin_r = style.margin_right_mm.map(mb_to_pt).unwrap_or(36.0).max(0.0);
            let gap = style.page_spacing_pt.unwrap_or(12.0).clamp(0.0, 72.0);
            let usable_w = (sheet_w - margin_l - margin_r - (cols as f32 - 1.0) * gap).max(1.0);
            let usable_h = (sheet_h - margin_t - margin_b - (rows as f32 - 1.0) * gap).max(1.0);
            let slot_w = usable_w / cols as f32;
            let slot_h = usable_h / rows as f32;
            let mut form_counter = 0u32;
            for slots in &sheets {
                let mut xobjects = Dictionary::new();
                let mut content = String::new();
                for (slot_idx, slot) in slots.iter().enumerate() {
                    let Some(page_id) = slot else { continue };
                    let (form_id, mb) = import_page_as_form(&mut out_doc, &src, *page_id)
                        .map_err(|e| fail(format!("{e}")))?;
                    form_counter += 1;
                    let form_name = format!("Fx{form_counter}");
                    xobjects.set(form_name.clone(), form_id);
                    let col = (slot_idx as u32 % cols) as f32;
                    let row = (slot_idx as u32 / cols) as f32;
                    let src_w = mb[2] - mb[0];
                    let src_h = mb[3] - mb[1];
                    let scale = (slot_w / src_w).min(slot_h / src_h);
                    let placed_w = src_w * scale;
                    let placed_h = src_h * scale;
                    let slot_x = margin_l + col * (slot_w + gap);
                    let slot_top_y = sheet_h - margin_t - row * (slot_h + gap);
                    let frame_x = slot_x + (slot_w - placed_w) / 2.0;
                    let frame_y = slot_top_y - slot_h + (slot_h - placed_h) / 2.0;
                    let tx = frame_x - mb[0] * scale;
                    let ty = frame_y - mb[1] * scale;
                    content.push_str(&format!(
                        "q {s:.4} 0 0 {s:.4} {x:.2} {y:.2} cm /{n} Do Q\n",
                        s = scale,
                        x = tx,
                        y = ty,
                        n = form_name
                    ));
                    if style.draw_frame_rect {
                        content.push_str(&format!(
                            "q 0.5 w 0.45 G {fx:.2} {fy:.2} {fw:.2} {fh:.2} re S Q\n",
                            fx = frame_x,
                            fy = frame_y,
                            fw = placed_w,
                            fh = placed_h
                        ));
                    }
                }
                let mut resources = Dictionary::new();
                resources.set("XObject", xobjects);
                let resources_id = out_doc.add_object(resources);
                let content_id =
                    out_doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
                let mut page = Dictionary::new();
                page.set("Type", "Page");
                page.set("Parent", out_pages_id);
                page.set("Contents", content_id);
                page.set("Resources", resources_id);
                page.set(
                    "MediaBox",
                    Object::Array(vec![
                        Object::Integer(0),
                        Object::Integer(0),
                        Object::Real(sheet_w),
                        Object::Real(sheet_h),
                    ]),
                );
                let page_id = out_doc.add_object(page);
                append_page(&mut out_doc, out_pages_id, page_id, &mut count);
                content_page_ids.push(page_id);
            }
        }
    }

    if style.cut_marks || !style.watermark_text.trim().is_empty() || style.page_numbers {
        let total_content = content_page_ids.len();
        let filename = original_input
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        for (i, &pid) in content_page_ids.iter().enumerate() {
            let (pw, ph) = page_box(&out_doc, pid)
                .map(|b| (b[2] - b[0], b[3] - b[1]))
                .unwrap_or_else(|| sheet_size_pt(style, page_size, first_box));
            let page_number_slots = if style.layout == LayoutMode::Booklet {
                let (mut sheet_w, mut sheet_h) = sheet_size_pt(style, page_size, first_box);
                if sheet_w < sheet_h {
                    std::mem::swap(&mut sheet_w, &mut sheet_h);
                }
                let margin_t = style.margin_top_mm.map(mb_to_pt).unwrap_or(36.0).max(0.0);
                let margin_b = style.margin_bottom_mm.map(mb_to_pt).unwrap_or(36.0).max(0.0);
                let margin_l = style.margin_left_mm.map(mb_to_pt).unwrap_or(36.0).max(0.0);
                let margin_r = style.margin_right_mm.map(mb_to_pt).unwrap_or(36.0).max(0.0);
                let gap = style.page_spacing_pt.unwrap_or(12.0).clamp(0.0, 72.0);
                let usable_w = (sheet_w - margin_l - margin_r - gap).max(1.0);
                let slot_w = usable_w / 2.0;
                let slot_h = (sheet_h - margin_t - margin_b).max(1.0);
                let total_logical = selected_ids.len() as u32;
                booklet_number_sheets
                    .get(i)
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .filter_map(|(slot_idx, number)| {
                        number.map(|page| {
                            let col = (slot_idx % 2) as f32;
                            let slot_x = margin_l + col * (slot_w + gap);
                            let slot_y = sheet_h - margin_t - slot_h;
                            (slot_x, slot_y, slot_w, slot_h, page, total_logical)
                        })
                    })
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            let (overlay, add_font) = build_overlay_commands(
                pw,
                ph,
                i + 1,
                total_content,
                &filename,
                style,
                if style.layout == LayoutMode::Booklet {
                    Some(&page_number_slots)
                } else {
                    None
                },
            );
            apply_overlay_to_page(&mut out_doc, pid, &overlay, add_font);
        }
    }

    if style.extra_empty_even_page && count % 2 != 0 {
        let (mut sw, mut sh) = sheet_size_pt(style, page_size, first_box);
        if style.layout != LayoutMode::Normal && sw < sh {
            std::mem::swap(&mut sw, &mut sh);
        }
        make_text_page(&mut out_doc, out_pages_id, &mut count, sw, sh, &[]);
    }

    let stem = sanitize_stem(original_input);
    let out_path = out_dir.join(format!("{index:03}-{stem}-transformed.pdf"));
    out_doc
        .save(&out_path)
        .map_err(|e| fail(format!("writing transformed PDF: {e}")))?;
    Ok(out_path)
}

fn convert_image_blocking(input: &Path, out_dir: &Path, index: usize, page_size: PageSize) -> AppResult<PathBuf> {
    let conv_err = |e: anyhow::Error| AppError::Conversion {
        path: input.display().to_string(),
        reason: format!("{e:#}"),
    };

    let mut img = image::ImageReader::open(input)
        .map_err(|e| conv_err(e.into()))
        .and_then(|r| r.decode().map_err(|e| conv_err(e.into())))?;

    apply_exif_orientation(&mut img, input);

    // Downscale very large images: beyond ~3300px on the long edge there is no
    // print-quality gain, but spool time and PDF size grow quickly.
    let (w, h) = img.dimensions();
    let longest = w.max(h);
    if longest > MAX_IMAGE_EDGE_PX {
        let scale = MAX_IMAGE_EDGE_PX as f32 / longest as f32;
        let nw = ((w as f32 * scale) as u32).max(1);
        let nh = ((h as f32 * scale) as u32).max(1);
        img = img.resize_exact(nw, nh, image::imageops::FilterType::Lanczos3);
    }

    let img = flatten_to_rgb(&img);
    let (px_w, px_h) = img.dimensions();

    let (page_w_mm, page_h_mm) = page_size.dimensions_mm();
    let avail_w = page_w_mm - 2.0 * PAGE_MARGIN_MM;
    let avail_h = page_h_mm - 2.0 * PAGE_MARGIN_MM;
    let raw_w_mm = px_w as f32 * 25.4 / EMBED_DPI;
    let raw_h_mm = px_h as f32 * 25.4 / EMBED_DPI;
    let scale = (avail_w / raw_w_mm).min(avail_h / raw_h_mm);
    let img_w_mm = raw_w_mm * scale;
    let img_h_mm = raw_h_mm * scale;
    // Centred on the page; printpdf's origin is bottom-left, but with a
    // centred image the offsets are symmetric either way.
    let translate_x = (page_w_mm - img_w_mm) / 2.0;
    let translate_y = (page_h_mm - img_h_mm) / 2.0;

    let title = sanitize_stem(input);
    let (doc, page1, layer1) = printpdf::PdfDocument::new(
        &title,
        printpdf::Mm(page_w_mm),
        printpdf::Mm(page_h_mm),
        "Layer 1",
    );
    // Build the XObject manually: printpdf's `from_dynamic_image` sits behind
    // the `embedded_images` feature, which pins an older `image` 0.24 whose
    // DynamicImage type is incompatible with ours (0.25). Raw RGB8 rows are
    // exactly what an unfiltered DeviceRGB XObject expects.
    let rgb = img.to_rgb8();
    let pdf_image = printpdf::Image {
        image: printpdf::ImageXObject {
            width: printpdf::Px(rgb.width() as usize),
            height: printpdf::Px(rgb.height() as usize),
            color_space: printpdf::ColorSpace::Rgb,
            bits_per_component: printpdf::ColorBits::Bit8,
            interpolate: true,
            image_data: rgb.into_raw(),
            image_filter: None,
            smask: None,
            clipping_bbox: None,
        },
    };
    let transform = printpdf::ImageTransform {
        translate_x: Some(printpdf::Mm(translate_x)),
        translate_y: Some(printpdf::Mm(translate_y)),
        rotate: None,
        scale_x: Some(scale),
        scale_y: Some(scale),
        dpi: Some(EMBED_DPI),
    };
    let current_layer = doc.get_page(page1).get_layer(layer1);
    pdf_image.add_to_layer(current_layer, transform);

    let out_path = out_dir.join(format!("{index:03}-{title}.pdf"));
    let file = std::fs::File::create(&out_path).map_err(|e| conv_err(e.into()))?;
    let mut writer = std::io::BufWriter::new(file);
    doc.save(&mut writer)
        .map_err(|e| anyhow::Error::msg(e.to_string()).context("writing image PDF"))
        .map_err(conv_err)?;
    Ok(out_path)
}

/// Composite RGBA over white so transparent images don't print black.
fn flatten_to_rgb(img: &image::DynamicImage) -> image::DynamicImage {
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut rgb = image::RgbImage::new(w, h);
    for (x, y, px) in rgba.enumerate_pixels() {
        let [r, g, b, a] = px.0;
        let a = a as u32;
        let blend = |c: u8| -> u8 {
            ((c as u32 * a + 255 * (255 - a)) / 255) as u8
        };
        rgb.put_pixel(x, y, image::Rgb([blend(r), blend(g), blend(b)]));
    }
    image::DynamicImage::ImageRgb8(rgb)
}

fn read_exif_orientation(path: &Path) -> Option<u32> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::BufReader::new(file);
    let exif = exif::Reader::new().read_from_container(&mut reader).ok()?;
    let field = exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)?;
    match &field.value {
        exif::Value::Short(v) => v.first().map(|x| *x as u32),
        exif::Value::Long(v) => v.first().copied(),
        exif::Value::Byte(v) => v.first().map(|x| *x as u32),
        exif::Value::SShort(v) => v.first().map(|x| *x as u32),
        exif::Value::SLong(v) => v.first().map(|x| *x as u32),
        _ => None,
    }
}

fn apply_exif_orientation(img: &mut image::DynamicImage, path: &Path) {
    // image 0.25 maps the raw EXIF orientation value (incl. transpose /
    // transverse) to the correct transform sequence.
    if let Some(raw) = read_exif_orientation(path) {
        if (1..=8).contains(&raw) {
            if let Some(orientation) = image::metadata::Orientation::from_exif(raw as u8) {
                img.apply_orientation(orientation);
            }
        }
    }
}

fn path_to_file_url(path: &Path) -> String {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let s = abs.display().to_string().replace('\\', "/");
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

/// Locate LibreOffice: PATH first, then standard install locations.
pub fn find_libreoffice() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("SOFFICE_PATH") {
        let p = PathBuf::from(&custom);
        if p.exists() {
            return Some(p);
        }
    }
    // On Windows prefer soffice.com (console launcher, waits for the real
    // soffice.bin and honours redirected stdio). soffice.exe is a detached
    // GUI launcher: it exits immediately while soffice.bin keeps running,
    // holding our stdout/stderr pipes open â€” which hung cmd.output() until
    // the conversion timeout in live testing.
    let exe_names: &[&str] = if cfg!(windows) {
        &["soffice.com", "soffice.exe", "soffice"]
    } else {
        &["soffice"]
    };
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in exe_names {
                let candidate = dir.join(name);
                if candidate.exists() {
                    // Guard: a bare "soffice" shim without .exe on Windows is
                    // still launchable; keep the first hit.
                    return Some(candidate);
                }
            }
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        for root in ["C:\\Program Files", "C:\\Program Files (x86)"] {
            candidates.push(PathBuf::from(format!(r"{root}\LibreOffice\program\soffice.com")));
            candidates.push(PathBuf::from(format!(r"{root}\LibreOffice\program\soffice.exe")));
        }
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            candidates.push(PathBuf::from(local.clone()).join(r"Programs\LibreOffice\program\soffice.com"));
            candidates.push(PathBuf::from(local).join(r"Programs\LibreOffice\program\soffice.exe"));
        }
    }
    #[cfg(target_os = "linux")]
    {
        for p in ["/usr/bin/soffice", "/usr/lib/libreoffice/program/soffice", "/snap/bin/soffice"] {
            candidates.push(PathBuf::from(p));
        }
    }
    candidates.into_iter().find(|p| p.exists())
}

/// `.docx` conversion entry point: LibreOffice first (crossâ€‘platform,
/// deterministic headless); on Windows, if LibreOffice is absent, fall back
/// to automating the user's installed Microsoft Word via COM (decision #37).
/// A presentâ€‘butâ€‘failing LibreOffice does *not* fall through â€” a corrupt
/// document should report LibreOffice's error, not hang in Word.
async fn convert_docx(input: &Path, out_dir: &Path, index: usize) -> AppResult<PathBuf> {
    match convert_docx_libreoffice(input, out_dir, index).await {
        Ok(path) => Ok(path),
        Err(AppError::MissingLibreOffice) => convert_docx_word(input, out_dir, index).await,
        Err(e) => Err(e),
    }
}

async fn convert_docx_libreoffice(input: &Path, out_dir: &Path, index: usize) -> AppResult<PathBuf> {
    let bin = find_libreoffice().ok_or(AppError::MissingLibreOffice)?;

    let lo_out = out_dir.join(format!("lo-{index:03}"));
    let profile = out_dir.join(format!("lo-profile-{index:03}"));
    std::fs::create_dir_all(&lo_out)?;
    std::fs::create_dir_all(&profile)?;

    let profile_arg: OsString = format!("-env:UserInstallation={}", path_to_file_url(&profile)).into();
    let mut cmd = tokio::process::Command::new(&bin);
    crate::printer::hide_console_window(&mut cmd);
    cmd.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .arg(&profile_arg)
        .arg("--headless")
        .arg("--norestore")
        .arg("--convert-to")
        .arg("pdf")
        .arg("--outdir")
        .arg(&lo_out)
        .arg(input);

    let output = tokio::time::timeout(Duration::from_secs(LIBREOFFICE_TIMEOUT_SECS), cmd.output())
        .await
        .map_err(|_| AppError::Conversion {
            path: input.display().to_string(),
            reason: format!("LibreOffice conversion timed out after {LIBREOFFICE_TIMEOUT_SECS}s"),
        })?
        .map_err(|e| AppError::Conversion {
            path: input.display().to_string(),
            reason: format!("failed to launch LibreOffice ({}): {e}", bin.display()),
        })?;

    let stem = input
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "document".to_string());
    let expected = lo_out.join(format!("{stem}.pdf"));
    if expected.exists() {
        return Ok(expected);
    }
    // Fall back to any PDF produced in the outdir.
    if let Ok(entries) = std::fs::read_dir(&lo_out) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("pdf") {
                return Ok(p);
            }
        }
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr.lines().last().unwrap_or("no output").trim().to_string();
    Err(AppError::Conversion {
        path: input.display().to_string(),
        reason: format!("LibreOffice produced no PDF (exit {}): {detail}", output.status),
    })
}

/// Is Microsoft Word COM automation (`Word.Application`) registered?
/// Windows only; always `false` elsewhere.
#[cfg(windows)]
pub async fn word_automation_available() -> bool {
    let script = "if ((Test-Path 'HKLM:\\SOFTWARE\\Classes\\Word.Application\\CLSID') -or \
                  (Test-Path 'HKCU:\\Software\\Classes\\Word.Application\\CLSID')) { 'yes' } else { 'no' }";
    let args = [
        std::ffi::OsString::from("-NoProfile"),
        std::ffi::OsString::from("-NonInteractive"),
        std::ffi::OsString::from("-Command"),
        std::ffi::OsString::from(script),
    ];
    match crate::printer::run_capture("powershell.exe", &args, &[]).await {
        Ok(out) => String::from_utf8_lossy(&out.stdout).trim() == "yes",
        Err(_) => false,
    }
}

#[cfg(not(windows))]
pub async fn word_automation_available() -> bool {
    false
}

#[cfg(windows)]
async fn word_process_ids() -> std::collections::HashSet<u32> {
    let args = [
        std::ffi::OsString::from("-NoProfile"),
        std::ffi::OsString::from("-NonInteractive"),
        std::ffi::OsString::from("-Command"),
        std::ffi::OsString::from(
            "(Get-Process WINWORD -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Id)",
        ),
    ];
    let mut ids = std::collections::HashSet::new();
    if let Ok(out) = crate::printer::run_capture("powershell.exe", &args, &[]).await {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if let Ok(id) = line.trim().parse::<u32>() {
                ids.insert(id);
            }
        }
    }
    ids
}

/// Kill WINWORD processes that appeared after `before` was taken. Used after
/// a failed/timedâ€‘out export: killing the PowerShell host does not stop the
/// COM server it spawned, which would otherwise linger as a zombie.
#[cfg(windows)]
async fn kill_new_word_processes(before: &std::collections::HashSet<u32>) {
    let after = word_process_ids().await;
    for pid in after.difference(before) {
        let script = format!("Stop-Process -Id {pid} -Force -ErrorAction SilentlyContinue");
        let args = [
            std::ffi::OsString::from("-NoProfile"),
            std::ffi::OsString::from("-NonInteractive"),
            std::ffi::OsString::from("-Command"),
            std::ffi::OsString::from(script),
        ];
        let _ = crate::printer::run_capture("powershell.exe", &args, &[]).await;
    }
}

/// Windows fallback: export via Microsoft Word COM (`ExportAsFixedFormat`,
/// format 17 = wdExportFormatPDF) through a PowerShell host. Paths travel in
/// environment variables, never stringâ€‘interpolated into the script.
#[cfg(windows)]
async fn convert_docx_word(input: &Path, out_dir: &Path, index: usize) -> AppResult<PathBuf> {
    let err = |reason: String| AppError::Conversion {
        path: input.display().to_string(),
        reason,
    };
    if !word_automation_available().await {
        return Err(err(
            "LibreOffice was not found and Microsoft Word COM automation is unavailable \
             (Word.Application is not registered). Install LibreOffice or Microsoft Word \
             to print .docx files."
                .to_string(),
        ));
    }

    let before = word_process_ids().await;
    let lo_out = out_dir.join(format!("lo-{index:03}"));
    std::fs::create_dir_all(&lo_out)?;
    let stem = input
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "document".to_string());
    let pdf_out = lo_out.join(format!("{stem}.pdf"));
    if pdf_out.exists() {
        let _ = std::fs::remove_file(&pdf_out);
    }

    const WORD_SCRIPT: &str = concat!(
        "$ErrorActionPreference = 'Stop'; ",
        "$word = $null; $doc = $null; ",
        "try { ",
        "$word = New-Object -ComObject Word.Application; ",
        "$word.Visible = $false; ",
        "$word.DisplayAlerts = 0; ",
        "try { $word.AutomationSecurity = 3 } catch {} ",
        "try { $word.Options.UpdateLinksOnOpen = $false } catch {} ",
        "$doc = $word.Documents.Open($env:KP_DOCX, $false, $true, $false); ",
        "$doc.ExportAsFixedFormat($env:KP_PDF_OUT, 17); ",
        "} finally { ",
        "if ($doc -ne $null) { try { $doc.Close($false) } catch {}; ",
        "try { [System.Runtime.InteropServices.Marshal]::ReleaseComObject($doc) | Out-Null } catch {} }; ",
        "if ($word -ne $null) { try { $word.Quit($false) } catch {}; ",
        "try { [System.Runtime.InteropServices.Marshal]::ReleaseComObject($word) | Out-Null } catch {} }; ",
        "[GC]::Collect(); [GC]::WaitForPendingFinalizers() ",
        "}"
    );
    let args = [
        std::ffi::OsString::from("-NoProfile"),
        std::ffi::OsString::from("-NonInteractive"),
        std::ffi::OsString::from("-Command"),
        std::ffi::OsString::from(WORD_SCRIPT),
    ];
    let docx_str = input.display().to_string();
    let pdf_str = pdf_out.display().to_string();
    let envs: [(&str, &str); 2] = [("KP_DOCX", docx_str.as_str()), ("KP_PDF_OUT", pdf_str.as_str())];
    let output_fut = crate::printer::run_capture("powershell.exe", &args, &envs);
    let output = match tokio::time::timeout(Duration::from_secs(WORD_TIMEOUT_SECS), output_fut).await {
        Err(_) => {
            kill_new_word_processes(&before).await;
            return Err(err(format!(
                "Microsoft Word conversion timed out after {WORD_TIMEOUT_SECS}s"
            )));
        }
        Ok(Err(e)) => {
            kill_new_word_processes(&before).await;
            return Err(err(format!("failed to run Microsoft Word automation: {e}")));
        }
        Ok(Ok(out)) => out,
    };

    // A successful export followed by a lingering hidden Word instance is
    // still cleaned up: only processes spawned during this attempt qualify.
    kill_new_word_processes(&before).await;

    if output.status.success() && pdf_out.exists() {
        return Ok(pdf_out);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or("no error output");
    // The common cause is Word not being installed/registered at all.
    let hint = if pdf_out.exists() {
        String::new()
    } else {
        " Install LibreOffice or Microsoft Word to print .docx files.".to_string()
    };
    Err(err(format!(
        "Microsoft Word conversion failed (exit {}): {detail}.{hint}",
        output.status
    )))
}

#[cfg(not(windows))]
async fn convert_docx_word(
    _input: &Path,
    _out_dir: &Path,
    _index: usize,
) -> AppResult<PathBuf> {
    Err(AppError::MissingLibreOffice)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pdf_pass_through_returns_source_when_valid() {
        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("sample.pdf");
        std::fs::write(&pdf, b"%PDF-1.4 fake body").unwrap();
        let out = convert_to_pdf(&pdf, dir.path(), 0, PageSize::A4, &PrintStyle::default()).await.unwrap();
        assert_eq!(out, pdf);
    }

    #[tokio::test]
    async fn pdf_with_bad_header_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("broken.pdf");
        std::fs::write(&pdf, b"not a pdf at all").unwrap();
        let err = convert_to_pdf(&pdf, dir.path(), 0, PageSize::A4, &PrintStyle::default()).await.unwrap_err();
        assert!(matches!(err, AppError::InvalidPdf(_)), "got: {err}");
    }

    #[tokio::test]
    async fn png_becomes_pdf_with_header() {
        let dir = tempfile::tempdir().unwrap();
        let png_path = dir.path().join("tiny.png");
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            16,
            12,
            image::Rgb([200, 30, 30]),
        ));
        img.save(&png_path).unwrap();
        let out = convert_to_pdf(&png_path, dir.path(), 1, PageSize::A4, &PrintStyle::default()).await.unwrap();
        assert!(out.exists());
        let bytes = std::fs::read(&out).unwrap();
        assert!(bytes.starts_with(b"%PDF-"), "output missing PDF header: {:?}", &bytes[..bytes.len().min(16)]);
        assert!(bytes.len() > 200, "suspiciously small PDF: {} bytes", bytes.len());
    }

    #[tokio::test]
    async fn missing_file_errors() {
        let dir = tempfile::tempdir().unwrap();
        let ghost = dir.path().join("nope.pdf");
        let err = convert_to_pdf(&ghost, dir.path(), 0, PageSize::Letter, &PrintStyle::default()).await.unwrap_err();
        assert!(matches!(err, AppError::NotFound(_)), "got: {err}");
    }

    #[test]
    fn sanitize_handles_spaces_and_unicode() {
        let p = Path::new("my r\u{00e9}sum\u{00e9} (final).png");
        assert_eq!(sanitize_stem(p), "my_r_sum___final_");
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc: u32 = 0xFFFF_FFFF;
        for &byte in data {
            crc ^= byte as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    /// Minimal stored (uncompressed) ZIP writer for the test fixture.
    fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        fn u16v(out: &mut Vec<u8>, v: u16) {
            out.extend_from_slice(&v.to_le_bytes());
        }
        fn u32v(out: &mut Vec<u8>, v: u32) {
            out.extend_from_slice(&v.to_le_bytes());
        }
        let mut out = Vec::new();
        let mut central: Vec<u8> = Vec::new();
        for (name, data) in entries {
            let crc = crc32(data);
            let offset = out.len() as u32;
            u32v(&mut out, 0x0403_4B50);
            u16v(&mut out, 20);
            u16v(&mut out, 0);
            u16v(&mut out, 0);
            u16v(&mut out, 0);
            u16v(&mut out, 0);
            u32v(&mut out, crc);
            u32v(&mut out, data.len() as u32);
            u32v(&mut out, data.len() as u32);
            u16v(&mut out, name.len() as u16);
            u16v(&mut out, 0);
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(data);

            u32v(&mut central, 0x0201_4B50);
            u16v(&mut central, 20);
            u16v(&mut central, 20);
            u16v(&mut central, 0);
            u16v(&mut central, 0);
            u16v(&mut central, 0);
            u16v(&mut central, 0);
            u32v(&mut central, crc);
            u32v(&mut central, data.len() as u32);
            u32v(&mut central, data.len() as u32);
            u16v(&mut central, name.len() as u16);
            u16v(&mut central, 0);
            u16v(&mut central, 0);
            u16v(&mut central, 0);
            u16v(&mut central, 0);
            u32v(&mut central, 0);
            u32v(&mut central, offset);
            central.extend_from_slice(name.as_bytes());
        }
        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        u32v(&mut out, 0x0605_4B50);
        u16v(&mut out, 0);
        u16v(&mut out, 0);
        u16v(&mut out, entries.len() as u16);
        u16v(&mut out, entries.len() as u16);
        u32v(&mut out, cd_size);
        u32v(&mut out, cd_offset);
        u16v(&mut out, 0);
        out
    }

    fn minimal_docx() -> Vec<u8> {
        let content_types: &[u8] = br##"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"##;
        let rels: &[u8] = br##"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"##;
        let document: &[u8] = br##"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>KofiPrint Word fallback test</w:t></w:r></w:p><w:sectPr/></w:body></w:document>"##;
        stored_zip(&[
            ("[Content_Types].xml", content_types),
            ("_rels/.rels", rels),
            ("word/document.xml", document),
        ])
    }

    /// Live test of the preferred LibreOffice path. Selfâ€‘skips when
    /// LibreOffice is not installed (decision #38).
    #[tokio::test]
    async fn docx_converts_via_libreoffice_when_available() {
        if find_libreoffice().is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let docx_path = dir.path().join("sample.docx");
        std::fs::write(&docx_path, minimal_docx()).unwrap();
        let out = convert_to_pdf(&docx_path, dir.path(), 0, PageSize::A4, &PrintStyle::default())
            .await
            .expect("LibreOffice should convert the .docx");
        let bytes = std::fs::read(&out).unwrap();
        assert!(bytes.starts_with(b"%PDF-"), "output missing PDF header");
        assert!(bytes.len() > 200, "suspiciously small PDF: {} bytes", bytes.len());
    }

    /// Live test of the Option B path. Selfâ€‘skips when LibreOffice is present
    /// (it stays preferred) or Word COM is unavailable.
    #[cfg(windows)]
    #[tokio::test]
    async fn docx_converts_via_word_fallback_when_libreoffice_absent() {
        if find_libreoffice().is_some() || !word_automation_available().await {
            return;
        }
        let before = word_process_ids().await;
        let dir = tempfile::tempdir().unwrap();
        let docx_path = dir.path().join("sample.docx");
        std::fs::write(&docx_path, minimal_docx()).unwrap();
        let out = convert_to_pdf(&docx_path, dir.path(), 0, PageSize::A4, &PrintStyle::default())
            .await
            .expect("Word COM fallback should convert the .docx");
        let bytes = std::fs::read(&out).unwrap();
        assert!(bytes.starts_with(b"%PDF-"), "output missing PDF header");
        assert!(bytes.len() > 200, "suspiciously small PDF: {} bytes", bytes.len());
        assert_eq!(
            word_process_ids().await,
            before,
            "hidden Word instance must not be left behind"
        );
    }

    #[test]
    fn page_range_parsing() {
        assert_eq!(parse_page_range("1,3-5,last", 10).unwrap(), vec![1, 3, 4, 5, 10]);
        assert_eq!(parse_page_range("5-3", 10).unwrap(), vec![5, 4, 3]);
        assert_eq!(parse_page_range("last1", 10).unwrap(), vec![9]);
        assert!(parse_page_range("11", 10).is_err());
        assert!(parse_page_range("banana", 10).is_err());
        assert!(parse_page_range("", 10).is_err());
    }

    #[test]
    fn page_selection_filters() {
        assert_eq!(
            select_pages("1-6", OddEven::Odd, false, false, 10).unwrap(),
            vec![1, 3, 5]
        );
        assert_eq!(
            select_pages("1-4,2-3", OddEven::All, false, true, 10).unwrap(),
            vec![1, 2, 3, 4]
        );
        assert_eq!(
            select_pages("", OddEven::All, true, false, 3).unwrap(),
            vec![3, 2, 1]
        );
    }

    fn text_pdf_with_pages(dir: &Path, pages: u32) -> PathBuf {
        let lines: Vec<String> = (0..pages * 36)
            .map(|i| format!("line {i}"))
            .collect();
        let path = dir.join("multi.pdf");
        make_text_pdf(&path, &lines, PageSize::A4).unwrap();
        path
    }

    fn pdf_page_count(path: &Path) -> usize {
        LopdfDocument::load(path).unwrap().get_pages().len()
    }

    #[test]
    fn pdf_text_hex_uses_winansi_bytes() {
        assert_eq!(pdf_text_hex("Aé"), "<41E9>");
        assert_eq!(pdf_text_hex("..."), "<2E2E2E>");
        assert_eq!(parse_hex_color("#ff0080"), (1.0, 0.0, 128.0 / 255.0));
    }

    #[test]
    fn metadata_for_pdf_and_png() {
        let dir = tempfile::tempdir().unwrap();
        let pdf = text_pdf_with_pages(dir.path(), 2);
        let meta = extract_metadata(&pdf, FileFormat::Pdf);
        assert_eq!(meta.page_count, Some(2));
        assert!(meta.file_size_bytes > 0);
        let w = meta.page_width_mm.unwrap();
        assert!((w - 210.0).abs() < 1.0, "A4 width expected, got {w}");

        let png_path = dir.path().join("tiny.png");
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(16, 12, image::Rgb([1, 2, 3])))
            .save(&png_path)
            .unwrap();
        let meta = extract_metadata(&png_path, FileFormat::Png);
        assert_eq!(meta.image_width_px, Some(16));
        assert_eq!(meta.image_height_px, Some(12));
        assert_eq!(meta.page_count, Some(1));
    }

    #[tokio::test]
    async fn page_range_subset_transform() {
        let dir = tempfile::tempdir().unwrap();
        let pdf = text_pdf_with_pages(dir.path(), 3);
        let style = PrintStyle {
            page_range: "2".to_string(),
            ..Default::default()
        };
        let out = convert_to_pdf(&pdf, dir.path(), 0, PageSize::A4, &style)
            .await
            .unwrap();
        assert_eq!(pdf_page_count(&out), 1);
    }

    #[tokio::test]
    async fn booklet_imposition_transform() {
        let dir = tempfile::tempdir().unwrap();
        let pdf = text_pdf_with_pages(dir.path(), 4);
        let style = PrintStyle {
            layout: LayoutMode::Booklet,
            ..Default::default()
        };
        let out = convert_to_pdf(&pdf, dir.path(), 0, PageSize::A4, &style)
            .await
            .unwrap();
        // 4 pages -> 1 folded sheet = 2 printed sides.
        assert_eq!(pdf_page_count(&out), 2);
        let doc = LopdfDocument::load(&out).unwrap();
        let first = *doc.get_pages().values().next().unwrap();
        let [x1, _y1, x2, _y2] = page_box(&doc, first).unwrap();
        assert!(x2 - x1 > 400.0, "booklet sheet should be landscape/wide, was {}", x2 - x1);
    }

    #[tokio::test]
    async fn nup_and_cover_transforms() {
        let dir = tempfile::tempdir().unwrap();
        let pdf = text_pdf_with_pages(dir.path(), 4);
        let style = PrintStyle {
            layout: LayoutMode::NUp,
            layout_cols: 2,
            layout_rows: 2,
            ..Default::default()
        };
        let out = convert_to_pdf(&pdf, dir.path(), 0, PageSize::A4, &style)
            .await
            .unwrap();
        assert_eq!(pdf_page_count(&out), 1);

        let style = PrintStyle {
            cover_page: CoverPageMode::Filename,
            ..Default::default()
        };
        let out = convert_to_pdf(&pdf, dir.path(), 1, PageSize::A4, &style)
            .await
            .unwrap();
        assert_eq!(pdf_page_count(&out), 5); // cover + 4 pages
    }
}
