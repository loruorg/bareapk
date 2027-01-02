//! Binary XML.

use super::{Pool, chunk, words};
use crate::manifest::{Attribute, Element};
use crate::res::kind;

const XML: u16 = 0x0003;
const RESOURCES: u16 = 0x0180;
const START_NAMESPACE: u16 = 0x0100;
const END_NAMESPACE: u16 = 0x0101;
const START: u16 = 0x0102;
const END: u16 = 0x0103;
/// The number that stands for no text.
const NONE: u32 = u32::MAX;
/// Attributes with a resource ID are in this namespace.
const ANDROID: &str = "http://schemas.android.com/apk/res/android";

/// Writes an element with all that is in it as a file of an APK.
pub fn xml(root: &Element) -> Vec<u8> {
    let (mut pool, mut ids, mut nodes) = (Pool::default(), Vec::new(), Vec::new());
    // The list of resource IDs goes with the first texts of the pool.
    names(root, &mut pool, &mut ids);
    let namespace = words(&[pool.index("android"), pool.index(ANDROID)]);
    nodes.extend(chunk(START_NAMESPACE, &line(root), &namespace));
    write(root, &mut pool, &mut nodes);
    nodes.extend(chunk(END_NAMESPACE, &line(root), &namespace));
    let mut body = pool.chunk();
    body.extend(chunk(RESOURCES, &[], &words(&ids)));
    body.extend(nodes);
    chunk(XML, &[], &body)
}

/// Where the element was in the source, and no comment.
fn line(element: &Element) -> Vec<u8> {
    words(&[element.line.max(1), NONE])
}

fn names(element: &Element, pool: &mut Pool, ids: &mut Vec<u32>) {
    for attribute in element.attributes.iter().filter(|attribute| attribute.id != 0) {
        if !ids.contains(&attribute.id) {
            ids.push(attribute.id);
            // Two IDs can have the same name, and each needs its own place.
            pool.0.push(attribute.name.clone());
        }
    }
    element.children.iter().for_each(|child| names(child, pool, ids));
}

fn write(element: &Element, pool: &mut Pool, out: &mut Vec<u8>) {
    let name = pool.index(&element.name);
    // The platform searches them by their IDs in this order.
    let mut all: Vec<&Attribute> = element.attributes.iter().collect();
    all.sort_by_key(|attribute| (attribute.id == 0, attribute.id));
    let mut body = words(&[NONE, name]);
    for value in [20u16, 20, all.len() as u16, 0, 0, 0] {
        body.extend(value.to_le_bytes());
    }
    for attribute in all {
        let namespace = if attribute.id == 0 { NONE } else { pool.index(ANDROID) };
        let (kind, data, text) = match &attribute.text {
            _ if attribute.resource != 0 => (kind::REFERENCE, attribute.resource, NONE),
            Some(text) => {
                let text = pool.index(text);
                (kind::STRING, text, text)
            }
            None => (attribute.value.kind, attribute.value.data, NONE),
        };
        body.extend(words(&[namespace, pool.index(&attribute.name), text]));
        body.extend([8, 0, 0, kind]);
        body.extend(data.to_le_bytes());
    }
    out.extend(chunk(START, &line(element), &body));
    element.children.iter().for_each(|child| write(child, pool, out));
    out.extend(chunk(END, &line(element), &words(&[NONE, name])));
}
