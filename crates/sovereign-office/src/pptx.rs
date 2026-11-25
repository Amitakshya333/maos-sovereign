use crate::artifact_from_bytes;
use crate::templates::{load_template_bytes, TemplateKind};
use crate::xml::{
    escape_xml, fit_emu_dimensions, insert_before_marker, load_png_with_dimensions, max_rid_number,
    normalize_zip_path, pack_zip_entries,
};
use sovereign_types::{
    Artifact, ArtifactKind, PptxSlideSpec, PptxSpec, Result, SourceCitation, SovereignError,
};
use std::io::{Cursor, Read};
use std::path::Path;
use zip::ZipArchive;

const PPTX_IMG_X: i64 = 6_600_000;
const PPTX_IMG_Y: i64 = 1_450_000;
const PPTX_MAX_IMG_CX: i64 = 4_900_000;
const PPTX_MAX_IMG_CY: i64 = 4_500_000;

pub(crate) fn write_pptx_impl(
    templates_dir: &Path,
    spec: &PptxSpec,
    out: &Path,
) -> Result<Artifact> {
    let template_bytes = load_template_bytes(templates_dir, TemplateKind::Pptx)?;
    let mut archive = ZipArchive::new(Cursor::new(template_bytes)).map_err(|e| {
        SovereignError::InvalidInput(format!("invalid base.pptx template archive: {e}"))
    })?;

    let mut entries: Vec<(String, Vec<u8>)> = Vec::with_capacity(archive.len() + 16);
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| {
            SovereignError::InvalidInput(format!("failed reading base.pptx entry #{i}: {e}"))
        })?;
        let name = normalize_zip_path(entry.name());
        if name.is_empty() || entry.name().ends_with('/') {
            continue;
        }
        // Strip template slides and slide rels; we regenerate them from PptxSpec.
        if (name.starts_with("ppt/slides/slide") && name.ends_with(".xml"))
            || (name.starts_with("ppt/slides/_rels/slide") && name.ends_with(".xml.rels"))
        {
            continue;
        }
        let mut data = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut data).map_err(|e| {
            SovereignError::Io(format!("failed reading base.pptx entry '{name}': {e}"))
        })?;
        entries.push((name, data));
    }

    let mut slides_to_render: Vec<PptxSlideSpec> = if spec.slides.is_empty() {
        vec![PptxSlideSpec {
            title: spec.deck_title.clone(),
            bullets: Vec::new(),
            image_path: None,
        }]
    } else {
        spec.slides.clone()
    };
    if !spec.sources.is_empty() {
        slides_to_render.extend(build_sources_slides(&spec.sources));
    }

    // Determine layout target available in template (prefer slideLayout2 for content, fallback slideLayout1)
    let layout_target = if entries
        .iter()
        .any(|(n, _)| n == "ppt/slideLayouts/slideLayout2.xml")
    {
        "../slideLayouts/slideLayout2.xml"
    } else {
        "../slideLayouts/slideLayout1.xml"
    };

    // Update ppt/_rels/presentation.xml.rels
    let pres_rels_idx = entries
        .iter()
        .position(|(n, _)| n == "ppt/_rels/presentation.xml.rels")
        .ok_or_else(|| {
            SovereignError::InvalidInput(
                "base.pptx missing 'ppt/_rels/presentation.xml.rels'".into(),
            )
        })?;
    let pres_rels_xml = String::from_utf8(entries[pres_rels_idx].1.clone()).map_err(|e| {
        SovereignError::InvalidInput(format!("presentation.xml.rels is not UTF-8: {e}"))
    })?;

    let mut kept_pres_rels = strip_xml_elements(&pres_rels_xml, "Relationship", |elem| {
        elem.contains("/relationships/slide\"") || elem.contains("/relationships/slide'")
    });
    let base_pres_rid = max_rid_number(&kept_pres_rels) + 1;

    let mut slide_rids: Vec<String> = Vec::with_capacity(slides_to_render.len());
    let mut new_pres_rels_frag = String::new();
    for (next_pres_rid, i) in (base_pres_rid..).zip(1..=slides_to_render.len()) {
        let rid = format!("rId{next_pres_rid}");
        new_pres_rels_frag.push_str(&format!(
            "  <Relationship Id=\"{rid}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide\" Target=\"slides/slide{i}.xml\"/>\n"
        ));
        slide_rids.push(rid);
    }
    kept_pres_rels =
        insert_before_marker(&kept_pres_rels, "</Relationships>", &new_pres_rels_frag)?;
    entries[pres_rels_idx].1 = kept_pres_rels.into_bytes();

    // Update ppt/presentation.xml <p:sldIdLst>
    let pres_idx = entries
        .iter()
        .position(|(n, _)| n == "ppt/presentation.xml")
        .ok_or_else(|| {
            SovereignError::InvalidInput("base.pptx missing 'ppt/presentation.xml'".into())
        })?;
    let pres_xml = String::from_utf8(entries[pres_idx].1.clone()).map_err(|e| {
        SovereignError::InvalidInput(format!("ppt/presentation.xml is not UTF-8: {e}"))
    })?;
    let mut sld_id_items = String::new();
    for (idx, rid) in slide_rids.iter().enumerate() {
        let sld_id = 256 + idx;
        sld_id_items.push_str(&format!("    <p:sldId id=\"{sld_id}\" r:id=\"{rid}\"/>\n"));
    }
    let new_sld_id_lst = format!("<p:sldIdLst>\n{sld_id_items}  </p:sldIdLst>");
    let updated_pres_xml = replace_sld_id_lst(&pres_xml, &new_sld_id_lst)?;
    entries[pres_idx].1 = updated_pres_xml.into_bytes();

    // Build slide XMLs, slide rels, and media entries
    let mut media_counter = 1usize;
    let mut added_png = false;
    let mut slide_ct_overrides = String::new();

    for (idx, slide) in slides_to_render.iter().enumerate() {
        let slide_num = idx + 1;
        let slide_path = format!("ppt/slides/slide{slide_num}.xml");
        let slide_rels_path = format!("ppt/slides/_rels/slide{slide_num}.xml.rels");

        slide_ct_overrides.push_str(&format!(
            "  <Override PartName=\"/{slide_path}\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slide+xml\"/>\n"
        ));

        let image_info = if let Some(img_path_str) = &slide.image_path {
            let (png_bytes, w_px, h_px) = load_png_with_dimensions(Path::new(img_path_str))?;
            let (cx, cy) = fit_emu_dimensions(w_px, h_px, PPTX_MAX_IMG_CX, PPTX_MAX_IMG_CY);
            let media_name = format!("image{media_counter}.png");
            media_counter += 1;
            added_png = true;
            entries.push((format!("ppt/media/{media_name}"), png_bytes));
            Some((media_name, cx, cy))
        } else {
            None
        };

        let slide_rels_xml = build_slide_rels_xml(
            layout_target,
            image_info.as_ref().map(|(name, _, _)| name.as_str()),
        );
        let slide_xml = build_slide_xml(
            &spec.deck_title,
            slide_num,
            slide,
            image_info
                .as_ref()
                .map(|(name, cx, cy)| (name.as_str(), *cx, *cy)),
        );

        entries.push((slide_path, slide_xml.into_bytes()));
        entries.push((slide_rels_path, slide_rels_xml.into_bytes()));
    }

    // Update [Content_Types].xml
    let ct_idx = entries
        .iter()
        .position(|(n, _)| n == "[Content_Types].xml")
        .ok_or_else(|| {
            SovereignError::InvalidInput("base.pptx missing '[Content_Types].xml'".into())
        })?;
    let ct_xml = String::from_utf8(entries[ct_idx].1.clone()).map_err(|e| {
        SovereignError::InvalidInput(format!("[Content_Types].xml is not UTF-8: {e}"))
    })?;
    let mut updated_ct = strip_xml_elements(&ct_xml, "Override", |elem| {
        elem.contains("PartName=\"/ppt/slides/slide")
            || elem.contains("PartName='/ppt/slides/slide")
    });
    if added_png
        && !updated_ct.contains("Extension=\"png\"")
        && !updated_ct.contains("Extension='png'")
    {
        slide_ct_overrides.push_str("  <Default Extension=\"png\" ContentType=\"image/png\"/>\n");
    }
    updated_ct = insert_before_marker(&updated_ct, "</Types>", &slide_ct_overrides)?;
    entries[ct_idx].1 = updated_ct.into_bytes();

    let out_bytes = pack_zip_entries(&entries)?;
    crate::validate_ooxml_bytes(&out_bytes)?;
    artifact_from_bytes(ArtifactKind::Pptx, out, &out_bytes)
}

const MAX_PPTX_SOURCES_PER_SLIDE: usize = 8;

fn build_sources_slides(sources: &[SourceCitation]) -> Vec<PptxSlideSpec> {
    let has_review = sources.iter().any(|s| s.requires_review);
    let total_pages = sources.len().div_ceil(MAX_PPTX_SOURCES_PER_SLIDE);
    sources
        .chunks(MAX_PPTX_SOURCES_PER_SLIDE)
        .enumerate()
        .map(|(page_idx, chunk)| {
            let mut bullets = Vec::with_capacity(chunk.len() + 1);
            if page_idx == 0 && has_review {
                bullets.push(
                    "VERIFICATION NOTICE: Includes VLM/OCR-derived sources marked REQUIRES REVIEW."
                        .to_owned(),
                );
            }
            for src in chunk {
                let page_part = match src.page {
                    Some(p) => format!(" (p. {p})"),
                    None => String::new(),
                };
                let review_part = if src.requires_review {
                    " [REQUIRES REVIEW — VLM/OCR derived]"
                } else {
                    ""
                };
                bullets.push(format!("{}{page_part}{review_part}", src.source_path));
            }
            let title = if total_pages == 1 || page_idx == 0 {
                "Sources & Verification".to_owned()
            } else {
                format!("Sources & Verification ({})", page_idx + 1)
            };
            PptxSlideSpec {
                title,
                bullets,
                image_path: None,
            }
        })
        .collect()
}

fn strip_xml_elements<F>(xml: &str, tag_name: &str, predicate: F) -> String
where
    F: Fn(&str) -> bool,
{
    let open_prefix = format!("<{tag_name}");
    let close_tag = format!("</{tag_name}>");
    let mut out = String::with_capacity(xml.len());
    let mut cursor = 0usize;

    while let Some(rel_pos) = xml[cursor..].find(&open_prefix) {
        let tag_start = cursor + rel_pos;
        let after_name_idx = tag_start + open_prefix.len();
        let next_byte = xml.as_bytes().get(after_name_idx).copied();
        if !matches!(next_byte, Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')) {
            out.push_str(&xml[cursor..after_name_idx]);
            cursor = after_name_idx;
            continue;
        }

        let Some(tag_end) = find_xml_tag_end(xml, tag_start) else {
            break;
        };
        let is_self_closing = xml[tag_start..tag_end].trim_end().ends_with('/');
        let elem_end = if is_self_closing {
            tag_end + 1
        } else if let Some(rel_close) = xml[tag_end + 1..].find(&close_tag) {
            tag_end + 1 + rel_close + close_tag.len()
        } else {
            tag_end + 1
        };

        let elem = &xml[tag_start..elem_end];
        if predicate(elem) {
            let mut prefix_slice = &xml[cursor..tag_start];
            let line_start = prefix_slice.rfind('\n').map_or(0, |i| i + 1);
            let only_indent_before = prefix_slice[line_start..]
                .bytes()
                .all(|b| b == b' ' || b == b'\t');
            let mut next_cursor = elem_end;
            if only_indent_before {
                if xml[next_cursor..].starts_with("\r\n") {
                    prefix_slice = &prefix_slice[..line_start];
                    next_cursor += 2;
                } else if xml[next_cursor..].starts_with('\n') {
                    prefix_slice = &prefix_slice[..line_start];
                    next_cursor += 1;
                }
            }
            out.push_str(prefix_slice);
            cursor = next_cursor;
        } else {
            out.push_str(&xml[cursor..elem_end]);
            cursor = elem_end;
        }
    }

    out.push_str(&xml[cursor..]);
    out
}

fn find_xml_tag_end(xml: &str, start: usize) -> Option<usize> {
    let bytes = xml.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = start;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
        i += 1;
    }
    None
}

fn replace_sld_id_lst(pres_xml: &str, replacement: &str) -> Result<String> {
    if let (Some(start), Some(end_rel)) = (
        pres_xml.find("<p:sldIdLst>"),
        pres_xml.find("</p:sldIdLst>"),
    ) {
        let end = end_rel + "</p:sldIdLst>".len();
        let mut out = String::with_capacity(pres_xml.len() + replacement.len());
        out.push_str(&pres_xml[..start]);
        out.push_str(replacement);
        out.push_str(&pres_xml[end..]);
        return Ok(out);
    }
    if let Some(start) = pres_xml.find("<p:sldIdLst/>") {
        let end = start + "<p:sldIdLst/>".len();
        let mut out = String::with_capacity(pres_xml.len() + replacement.len());
        out.push_str(&pres_xml[..start]);
        out.push_str(replacement);
        out.push_str(&pres_xml[end..]);
        return Ok(out);
    }
    insert_before_marker(pres_xml, "</p:presentation>", &format!("  {replacement}\n"))
}

fn build_slide_rels_xml(layout_target: &str, image_name: Option<&str>) -> String {
    let image_rel = match image_name {
        Some(name) => format!(
            "\n  <Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"../media/{}\"/>",
            escape_xml(name)
        ),
        None => String::new(),
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="{}"/>{}
</Relationships>"#,
        escape_xml(layout_target),
        image_rel
    )
}

fn build_slide_xml(
    deck_title: &str,
    slide_num: usize,
    slide: &PptxSlideSpec,
    image: Option<(&str, i64, i64)>,
) -> String {
    let has_image = image.is_some();
    let bullets_cx = if has_image { 5_700_000 } else { 10_820_400 };

    let mut bullets_xml = String::new();
    if slide.bullets.is_empty() {
        bullets_xml.push_str(
            "<a:p><a:pPr><a:buNone/></a:pPr><a:r><a:rPr lang=\"en-US\" sz=\"1800\" dirty=\"0\"/><a:t/></a:r></a:p>",
        );
    } else {
        for bullet in &slide.bullets {
            bullets_xml.push_str(&format!(
                r#"<a:p>
            <a:pPr marL="228600" indent="-228600"><a:buChar char="&#x2022;"/><a:spcAft><a:spcPts val="800"/></a:spcAft></a:pPr>
            <a:r>
              <a:rPr lang="en-US" sz="1800" dirty="0">
                <a:solidFill><a:srgbClr val="1E293B"/></a:solidFill>
              </a:rPr>
              <a:t>{}</a:t>
            </a:r>
          </a:p>
          "#,
                escape_xml(bullet)
            ));
        }
    }

    let pic_xml = match image {
        Some((name, cx, cy)) => format!(
            r#"<p:pic>
        <p:nvPicPr>
          <p:cNvPr id="4" name="{}"/>
          <p:cNvPicPr><a:picLocks noChangeAspect="1"/></p:cNvPicPr>
          <p:nvPr/>
        </p:nvPicPr>
        <p:blipFill>
          <a:blip r:embed="rId2"/>
          <a:stretch><a:fillRect/></a:stretch>
        </p:blipFill>
        <p:spPr>
          <a:xfrm>
            <a:off x="{PPTX_IMG_X}" y="{PPTX_IMG_Y}"/>
            <a:ext cx="{cx}" cy="{cy}"/>
          </a:xfrm>
          <a:prstGeom prst="rect"><a:avLst/></a:prstGeom>
        </p:spPr>
      </p:pic>"#,
            escape_xml(name)
        ),
        None => String::new(),
    };

    let footer_text = if deck_title.trim().is_empty() {
        format!("Slide {slide_num}")
    } else {
        format!("{deck_title} | Slide {slide_num}")
    };

    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld>
    <p:spTree>
      <p:nvGrpSpPr>
        <p:cNvPr id="1" name=""/>
        <p:cNvGrpSpPr/>
        <p:nvPr/>
      </p:nvGrpSpPr>
      <p:grpSpPr>
        <a:xfrm>
          <a:off x="0" y="0"/>
          <a:ext cx="0" cy="0"/>
          <a:chOff x="0" y="0"/>
          <a:chExt cx="0" cy="0"/>
        </a:xfrm>
      </p:grpSpPr>
      <p:sp>
        <p:nvSpPr>
          <p:cNvPr id="2" name="Title"/>
          <p:cNvSpPr/>
          <p:nvPr/>
        </p:nvSpPr>
        <p:spPr>
          <a:xfrm>
            <a:off x="685800" y="457200"/>
            <a:ext cx="10820400" cy="750000"/>
          </a:xfrm>
          <a:prstGeom prst="rect"><a:avLst/></a:prstGeom>
        </p:spPr>
        <p:txBody>
          <a:bodyPr vert="horz" lIns="100000" tIns="100000" rIns="100000" bIns="100000" rtlCol="0" anchor="t"/>
          <a:lstStyle/>
          <a:p>
            <a:pPr algn="l"><a:buNone/></a:pPr>
            <a:r>
              <a:rPr lang="en-US" sz="2600" b="1" dirty="0">
                <a:solidFill><a:srgbClr val="0F172A"/></a:solidFill>
              </a:rPr>
              <a:t>{}</a:t>
            </a:r>
          </a:p>
        </p:txBody>
      </p:sp>
      <p:sp>
        <p:nvSpPr>
          <p:cNvPr id="3" name="Content"/>
          <p:cNvSpPr/>
          <p:nvPr/>
        </p:nvSpPr>
        <p:spPr>
          <a:xfrm>
            <a:off x="685800" y="1400000"/>
            <a:ext cx="{bullets_cx}" cy="4600000"/>
          </a:xfrm>
          <a:prstGeom prst="rect"><a:avLst/></a:prstGeom>
        </p:spPr>
        <p:txBody>
          <a:bodyPr vert="horz" lIns="100000" tIns="100000" rIns="100000" bIns="100000" rtlCol="0" anchor="t"/>
          <a:lstStyle/>
          {bullets_xml}
        </p:txBody>
      </p:sp>
      {pic_xml}
      <p:sp>
        <p:nvSpPr>
          <p:cNvPr id="5" name="Footer"/>
          <p:cNvSpPr/>
          <p:nvPr/>
        </p:nvSpPr>
        <p:spPr>
          <a:xfrm>
            <a:off x="685800" y="6300000"/>
            <a:ext cx="10820400" cy="350000"/>
          </a:xfrm>
          <a:prstGeom prst="rect"><a:avLst/></a:prstGeom>
        </p:spPr>
        <p:txBody>
          <a:bodyPr vert="horz" lIns="100000" tIns="50000" rIns="100000" bIns="50000" rtlCol="0" anchor="b"/>
          <a:lstStyle/>
          <a:p>
            <a:pPr algn="r"><a:buNone/></a:pPr>
            <a:r>
              <a:rPr lang="en-US" sz="1000" dirty="0">
                <a:solidFill><a:srgbClr val="94A3B8"/></a:solidFill>
              </a:rPr>
              <a:t>{}</a:t>
            </a:r>
          </a:p>
        </p:txBody>
      </p:sp>
    </p:spTree>
  </p:cSld>
  <p:clrMapOvr>
    <a:masterClrMapping/>
  </p:clrMapOvr>
</p:sld>"#,
        escape_xml(&slide.title),
        escape_xml(&footer_text)
    )
}
