use roxmltree::{Document, Node, ParsingOptions};
use std::{ptr, slice, str};

const MAX_PACKET: usize = 128 * 1024;
const MAX_APP_LIST: usize = 4 * 1024 * 1024;
const MAX_NODES: u32 = 100_000;
const MALFORMED: i32 = 0;
const MISSING: i32 = 1;
const FIELD: i32 = 2;
const APP_LIST: i32 = 3;
const HOST_ERROR: i32 = 4;

fn word(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn text(out: &mut Vec<u8>, value: Option<&str>) {
    match value {
        Some(value) => {
            word(out, value.len() as i32);
            out.extend_from_slice(value.as_bytes());
        }
        None => word(out, -1),
    }
}

fn named(node: Node<'_, '_>, name: &str) -> bool {
    node.is_element() && node.tag_name().name() == name
}

fn value(node: Node<'_, '_>) -> Option<String> {
    let mut parts = node.children().filter(Node::is_text);
    let first = parts.next()?.text()?;
    let mut result = first.to_owned();
    for part in parts.filter_map(|part| part.text()) {
        result.push_str(part);
    }
    Some(result)
}

fn app_records(out: &mut Vec<u8>, root: Node<'_, '_>) {
    word(out, APP_LIST);
    let count_offset = out.len();
    word(out, 0);
    let mut count = 0i32;
    for app in root.descendants().filter(|node| named(*node, "App")) {
        let mut id = None;
        let mut title = None;
        let mut hdr = false;
        for child in app.children().filter(Node::is_element) {
            match child.tag_name().name() {
                "ID" => {
                    if let Some(parsed) = value(child).and_then(|data| data.parse::<i32>().ok()) {
                        id = Some(parsed);
                    }
                }
                "AppTitle" => {
                    if let Some(data) = value(child) {
                        title = Some(data);
                    }
                }
                "IsHdrSupported" => hdr = value(child).is_some_and(|data| data == "1"),
                _ => {}
            }
        }
        if let Some(id) = id {
            word(out, id);
            word(out, i32::from(hdr));
            text(out, Some(title.as_deref().unwrap_or("")));
            count += 1;
        }
    }
    out[count_offset..count_offset + 4].copy_from_slice(&count.to_le_bytes());
}

fn parse(xml: &[u8], field: Option<&[u8]>) -> Option<Vec<u8>> {
    if xml.len()
        > if field.is_some() {
            MAX_PACKET
        } else {
            MAX_APP_LIST
        }
    {
        return None;
    }
    let doc = Document::parse_with_options(
        str::from_utf8(xml).ok()?,
        ParsingOptions {
            nodes_limit: MAX_NODES,
            ..ParsingOptions::default()
        },
    )
    .ok()?;
    let root = doc.root_element();
    if !named(root, "root") {
        return None;
    }

    // NVIDIA sent 4294967295 on some versions; Java's signed narrowing produced -1.
    let status = root.attribute("status_code")?.parse::<i64>().ok()? as i32;
    let mut out = Vec::new();
    if status != 200 {
        let message = root.attribute("status_message");
        word(&mut out, HOST_ERROR);
        if status == -1 && message == Some("Invalid") {
            word(&mut out, 418);
            text(
                &mut out,
                Some("Missing audio capture device. Reinstall GeForce Experience."),
            );
        } else {
            word(&mut out, status);
            text(&mut out, message);
        }
    } else if let Some(field) = field {
        let field = str::from_utf8(field).ok()?;
        let result = root
            .descendants()
            .filter(|node| named(*node, field))
            .find_map(value);
        if let Some(result) = result {
            word(&mut out, FIELD);
            text(&mut out, Some(&result));
        } else {
            word(&mut out, MISSING);
        }
    } else {
        app_records(&mut out, root);
    }
    Some(out)
}

#[repr(C)]
pub struct XmlResult {
    pub bytes: *mut u8,
    pub len: usize,
}

#[no_mangle]
pub unsafe extern "C" fn pl_android_parse_host_xml(
    xml: *const u8,
    xml_len: usize,
    field: *const u8,
    field_len: usize,
) -> XmlResult {
    let mut result = if xml.is_null() || xml_len == 0 {
        None
    } else {
        let field = if field.is_null() {
            None
        } else {
            Some(slice::from_raw_parts(field, field_len))
        };
        parse(slice::from_raw_parts(xml, xml_len), field)
    }
    .unwrap_or_else(|| MALFORMED.to_le_bytes().to_vec())
    .into_boxed_slice();

    let out = XmlResult {
        bytes: result.as_mut_ptr(),
        len: result.len(),
    };
    std::mem::forget(result);
    out
}

#[no_mangle]
pub unsafe extern "C" fn pl_android_free_host_xml(result: XmlResult) {
    if !result.bytes.is_null() {
        drop(Box::from_raw(ptr::slice_from_raw_parts_mut(
            result.bytes,
            result.len,
        )));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expected(kind: i32, content: Option<&str>) -> Vec<u8> {
        let mut out = kind.to_le_bytes().to_vec();
        if let Some(content) = content {
            text(&mut out, Some(content));
        }
        out
    }

    #[test]
    fn reads_game_stream_fields_without_losing_unicode_or_xml_text() {
        let xml = br#"<?xml version="1.0"?><g:root xmlns:g="urn:games" status_code="200">
                        <g:hostname/><g:hostname>&#x1F4BB; &amp; <![CDATA[Display]]></g:hostname>
                        <g:hostname>second</g:hostname></g:root>"#;
        assert_eq!(
            parse(xml, Some(b"hostname")).unwrap(),
            expected(FIELD, Some("💻 & Display"))
        );
        assert_eq!(
            parse(xml, Some(b"uniqueid")).unwrap(),
            expected(MISSING, None)
        );
    }

    #[test]
    fn preserves_host_error_mapping_and_missing_status_message() {
        let mut legacy = expected(HOST_ERROR, None);
        word(&mut legacy, 418);
        text(
            &mut legacy,
            Some("Missing audio capture device. Reinstall GeForce Experience."),
        );
        assert_eq!(
            parse(
                br#"<root status_code="4294967295" status_message="Invalid"/>"#,
                None
            )
            .unwrap(),
            legacy
        );
        let mut denied = expected(HOST_ERROR, None);
        word(&mut denied, 401);
        text(&mut denied, None);
        assert_eq!(
            parse(br#"<root status_code="401"/>"#, Some(b"hostname")).unwrap(),
            denied
        );
    }

    #[test]
    fn lists_valid_apps_and_keeps_defaults_for_optional_fields() {
        let xml = br#"<root status_code="200">
            <App><ID>wrong</ID><AppTitle>discard</AppTitle></App>
            <App><AppTitle>Desktop &amp; games</AppTitle><ID>7</ID><IsHdrSupported>1</IsHdrSupported></App>
            <App><ID>9</ID></App>
        </root>"#;
        let mut out = expected(APP_LIST, None);
        for number in [2, 7, 1] {
            word(&mut out, number);
        }
        text(&mut out, Some("Desktop & games"));
        word(&mut out, 9);
        word(&mut out, 0);
        text(&mut out, Some(""));
        assert_eq!(parse(xml, None).unwrap(), out);
    }

    #[test]
    fn rejects_invalid_xml_statuses_and_over_limit_packet() {
        for xml in [
            "<root status_code='200'><Name>unterminated",
            "<root status_code='oops'/>",
            "<other status_code='200'/>",
            "<root/>",
            "<!DOCTYPE root [<!ENTITY title 'expansion'>]><root status_code='200'>&title;</root>",
        ] {
            assert!(parse(xml.as_bytes(), Some(b"Name")).is_none(), "{xml}");
        }
        assert!(parse(&vec![b' '; MAX_PACKET + 1], Some(b"Name")).is_none());
    }
}
