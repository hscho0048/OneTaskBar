//! Toast notification payload parser (`native/src/system/NotificationActivation.cpp:83-117`).

use quick_xml::Reader;
use quick_xml::events::Event;

pub const MAX_TOAST_XML_BYTES: usize = 524_288;

/// Extracted activation metadata from a stored `ToastGeneric` XML payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastPayload {
    pub launch: String,
    pub activation_type: String,
}

fn strip_whitespace(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Parses a Toast XML string, matching `ToastGeneric` first-two `<text>` lines against `notification_words`
/// (`NotificationActivation.cpp:83-117`). `quick-xml` does not expand external DTD entities.
pub fn parse_toast_payload(xml: &str, notification_words: &str) -> Option<ToastPayload> {
    if xml.is_empty() || xml.len() > MAX_TOAST_XML_BYTES {
        return None;
    }

    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);

    let mut launch = String::new();
    let mut activation_type = String::new();
    let mut in_generic_binding = false;
    let mut in_text = false;
    let mut text_count = 0usize;
    let mut shown = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = e.name();
                if name.as_ref() == b"toast" {
                    for attr in e.attributes().flatten() {
                        match attr.key.as_ref() {
                            b"launch" => {
                                launch = attr.unescape_value().ok()?.into_owned();
                            }
                            b"activationType" => {
                                activation_type = attr.unescape_value().ok()?.into_owned();
                            }
                            _ => {}
                        }
                    }
                } else if name.as_ref() == b"binding" {
                    in_generic_binding = e
                        .attributes()
                        .flatten()
                        .any(|a| a.key.as_ref() == b"template" && a.value.as_ref() == b"ToastGeneric");
                } else if name.as_ref() == b"text" && in_generic_binding {
                    text_count += 1;
                    in_text = text_count <= 2;
                }
            }
            Ok(Event::Empty(e)) => {
                let name = e.name();
                if name.as_ref() == b"toast" {
                    for attr in e.attributes().flatten() {
                        match attr.key.as_ref() {
                            b"launch" => launch = attr.unescape_value().ok()?.into_owned(),
                            b"activationType" => {
                                activation_type = attr.unescape_value().ok()?.into_owned();
                            }
                            _ => {}
                        }
                    }
                }
            }
            Ok(Event::End(e)) => match e.name().as_ref() {
                b"text" => in_text = false,
                b"binding" => in_generic_binding = false,
                _ => {}
            },
            Ok(Event::Text(t)) if in_text => {
                shown.push_str(&t.decode().ok()?);
            }
            Ok(Event::GeneralRef(g)) if in_text => {
                let name = g.decode().ok()?;
                match name.as_ref() {
                    "amp" => shown.push('&'),
                    "lt" => shown.push('<'),
                    "gt" => shown.push('>'),
                    "quot" => shown.push('"'),
                    "apos" => shown.push('\''),
                    _ => {
                        if let Some(ch) = g.resolve_char_ref().ok().flatten() {
                            shown.push(ch);
                        }
                    }
                }
            }
            Ok(Event::CData(c)) if in_text => {
                shown.push_str(&String::from_utf8_lossy(c.as_ref()));
            }
            Ok(Event::Eof) => break,
            Err(_) => return None,
            _ => {}
        }
    }

    let expected = strip_whitespace(notification_words);
    if shown.is_empty() || expected.is_empty() || strip_whitespace(&shown) != expected {
        return None;
    }

    Some(ToastPayload {
        launch,
        activation_type: if activation_type.is_empty() {
            "foreground".to_owned()
        } else {
            activation_type
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_toast_generic_and_rejects_mismatched_or_oversized_xml() {
        let xml = r#"
<toast launch="action=openChat&amp;id=42" activationType="protocol">
  <visual>
    <binding template="ToastGeneric">
      <text>Alice</text>
      <text>Hello world</text>
      <text>Ignored third line</text>
    </binding>
  </visual>
</toast>"#;
        let payload = parse_toast_payload(xml, "Alice\nHello world").expect("matching payload");
        assert_eq!(payload.launch, "action=openChat&id=42");
        assert_eq!(payload.activation_type, "protocol");

        assert!(parse_toast_payload(xml, "Bob\nOther").is_none());

        let entity_xml = r#"
<toast launch="x">
  <visual>
    <binding template="ToastGeneric">
      <text>Cats &amp; Dogs &#38; Kids</text>
      <text>5 &lt; 10 &gt; 1</text>
    </binding>
  </visual>
</toast>"#;
        assert!(parse_toast_payload(entity_xml, "Cats & Dogs & Kids\n5 < 10 > 1").is_some());

        let huge = "<toast>".to_owned() + &"a".repeat(MAX_TOAST_XML_BYTES + 1) + "</toast>";
        assert!(parse_toast_payload(&huge, "a").is_none());
    }
}
