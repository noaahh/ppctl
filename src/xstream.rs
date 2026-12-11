//! Lossless reader/writer for XStream XML with relative XPath references.
//!
//! Every element becomes an [`Elem`] slot pointing at an object. A `reference="…"`
//! element simply points at the object it references, so the tree is an object
//! graph. On write, the first slot (document order) of each object gets the full
//! content and later slots get a freshly computed relative path, exactly like
//! XStream does when marshalling. Inserting or deleting elements therefore can
//! never leave a stale positional reference behind.

use anyhow::{anyhow, bail, Context, Result};
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use std::collections::HashMap;

pub type ObjId = usize;

/// Attributes XStream writes on the slot (field), even for references. Everything
/// else is data of the object itself and travels with it.
const SLOT_ATTRS: &[&str] = &["class", "defined-in"];

#[derive(Clone, Debug)]
pub struct Elem {
    pub tag: String,
    /// Slot metadata such as `class` (never `reference`).
    pub attrs: Vec<(String, String)>,
    pub obj: ObjId,
}

#[derive(Clone, Debug)]
pub enum Content {
    /// `<tag/>`
    Empty,
    /// `<tag>text</tag>` (text may be empty: `<tag></tag>`)
    Text(String),
    Children(Vec<Elem>),
}

#[derive(Clone, Debug)]
pub struct Obj {
    /// Data attributes of the object, e.g. `currency`/`amount` on a Money.
    pub attrs: Vec<(String, String)>,
    pub content: Content,
}

pub struct Doc {
    pub objs: Vec<Obj>,
    pub root: Elem,
    head: String,
    tail: String,
}

struct Frame {
    elem: Elem,
    is_ref: bool,
    path: Vec<String>,
    counts: HashMap<String, usize>,
    children: Vec<Elem>,
    text: String,
}

fn key(path: &[String]) -> String {
    let mut s = String::new();
    for p in path {
        s.push('/');
        s.push_str(p);
    }
    s
}

fn resolve(cur: &[String], rel: &str) -> String {
    let mut segs: Vec<String> = if rel.starts_with('/') {
        vec![]
    } else {
        cur.to_vec()
    };
    for part in rel.split('/').filter(|p| !p.is_empty() && *p != ".") {
        if part == ".." {
            segs.pop();
        } else if part.ends_with(']') {
            segs.push(part.to_string());
        } else {
            segs.push(format!("{part}[1]"));
        }
    }
    key(&segs)
}

fn relative(cur: &[String], target: &[String]) -> String {
    let n = cur.iter().zip(target).take_while(|(a, b)| a == b).count();
    let mut parts: Vec<String> = vec!["..".into(); cur.len() - n];
    parts.extend(
        target[n..]
            .iter()
            .map(|s| s.strip_suffix("[1]").unwrap_or(s).to_string()),
    );
    parts.join("/")
}

/// Characters allowed in XML 1.0 documents.
pub fn xml_char_ok(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}')
}

fn escape_text(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\r' => out.push_str("&#xd;"),
            c => out.push(c),
        }
    }
}

/// Attribute values also need tab and newline escaped, or XML normalization turns them into spaces.
fn escape_attr(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '\n' => out.push_str("&#xa;"),
            '\t' => out.push_str("&#x9;"),
            c => escape_text(c.encode_utf8(&mut [0; 4]), out),
        }
    }
}

fn write_attrs(attrs: &[(String, String)], out: &mut String) {
    for (k, v) in attrs {
        out.push(' ');
        out.push_str(k);
        out.push_str("=\"");
        escape_attr(v, out);
        out.push('"');
    }
}

impl Doc {
    pub fn parse(src: &str) -> Result<Doc> {
        let mut r = Reader::from_str(src);
        r.config_mut().trim_text(false);
        let mut objs: Vec<Obj> = Vec::new();
        let mut paths: HashMap<String, ObjId> = HashMap::new();
        let mut stack: Vec<Frame> = Vec::new();
        let mut root = None;
        let (mut root_start, mut root_end) = (0usize, src.len());

        let mut open =
            |e: &BytesStart, stack: &mut Vec<Frame>, objs: &mut Vec<Obj>| -> Result<Frame> {
                let tag = String::from_utf8(e.name().as_ref().to_vec())?;
                let (mut slot, mut data) = (Vec::new(), Vec::new());
                let mut reference = None;
                for a in e.attributes() {
                    let a = a?;
                    let k = String::from_utf8(a.key.as_ref().to_vec())?;
                    let v = a.unescape_value()?.into_owned();
                    if k == "reference" {
                        reference = Some(v);
                    } else if SLOT_ATTRS.contains(&k.as_str()) {
                        slot.push((k, v));
                    } else {
                        data.push((k, v));
                    }
                }
                let idx = match stack.last_mut() {
                    Some(p) => {
                        let c = p.counts.entry(tag.clone()).or_insert(0);
                        *c += 1;
                        *c
                    }
                    None => 1,
                };
                let mut path = stack.last().map(|f| f.path.clone()).unwrap_or_default();
                path.push(format!("{tag}[{idx}]"));
                let (obj, is_ref) = match reference {
                    Some(rf) => {
                        if !data.is_empty() {
                            bail!(
                            "reference at {} carries data attributes, which XStream never writes",
                            key(&path)
                        );
                        }
                        let target = resolve(&path, &rf);
                        let obj = *paths.get(&target).ok_or_else(|| {
                            anyhow!("unresolved reference {rf:?} at {}", key(&path))
                        })?;
                        (obj, true)
                    }
                    None => {
                        objs.push(Obj {
                            attrs: data,
                            content: Content::Empty,
                        });
                        (objs.len() - 1, false)
                    }
                };
                paths.insert(key(&path), obj);
                Ok(Frame {
                    elem: Elem {
                        tag,
                        attrs: slot,
                        obj,
                    },
                    is_ref,
                    path,
                    counts: HashMap::new(),
                    children: vec![],
                    text: String::new(),
                })
            };

        let close = |f: Frame, self_closing: bool, objs: &mut Vec<Obj>| -> Elem {
            if !f.is_ref {
                objs[f.elem.obj].content = if !f.children.is_empty() {
                    Content::Children(f.children)
                } else if self_closing {
                    Content::Empty
                } else {
                    Content::Text(f.text)
                };
            }
            f.elem
        };

        loop {
            let before = r.buffer_position() as usize;
            match r.read_event().context("XML syntax error")? {
                Event::Start(e) => {
                    if stack.is_empty() {
                        root_start = before;
                    }
                    let f = open(&e, &mut stack, &mut objs)?;
                    stack.push(f);
                }
                Event::Empty(e) => {
                    if stack.is_empty() {
                        root_start = before;
                    }
                    let f = open(&e, &mut stack, &mut objs)?;
                    let el = close(f, true, &mut objs);
                    match stack.last_mut() {
                        Some(p) => p.children.push(el),
                        None => {
                            root = Some(el);
                            root_end = r.buffer_position() as usize;
                        }
                    }
                }
                Event::End(_) => {
                    let f = stack.pop().ok_or_else(|| anyhow!("unbalanced end tag"))?;
                    let el = close(f, false, &mut objs);
                    match stack.last_mut() {
                        Some(p) => p.children.push(el),
                        None => {
                            root = Some(el);
                            root_end = r.buffer_position() as usize;
                        }
                    }
                }
                Event::Text(t) => {
                    if let Some(f) = stack.last_mut() {
                        f.text.push_str(&t.unescape()?);
                    }
                }
                Event::CData(t) => {
                    if let Some(f) = stack.last_mut() {
                        f.text.push_str(&String::from_utf8_lossy(&t));
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
        let root = root.ok_or_else(|| anyhow!("no root element"))?;
        Ok(Doc {
            objs,
            root,
            head: src[..root_start].to_string(),
            tail: src[root_end..].to_string(),
        })
    }

    pub fn to_xml(&self) -> String {
        let mut out = String::with_capacity(1 << 20);
        out.push_str(&self.head);
        let mut emitted: HashMap<ObjId, Vec<String>> = HashMap::new();
        self.write(&self.root, &mut Vec::new(), 1, 0, &mut emitted, &mut out);
        out.push_str(&self.tail);
        out
    }

    /// Characters that would make the document unreadable for an XML parser.
    pub fn invalid_chars(xml: &str) -> Option<(usize, char)> {
        xml.char_indices().find(|(_, c)| !xml_char_ok(*c))
    }

    fn write(
        &self,
        e: &Elem,
        path: &mut Vec<String>,
        idx: usize,
        depth: usize,
        emitted: &mut HashMap<ObjId, Vec<String>>,
        out: &mut String,
    ) {
        path.push(format!("{}[{}]", e.tag, idx));
        out.push('<');
        out.push_str(&e.tag);
        write_attrs(&e.attrs, out);
        if let Some(target) = emitted.get(&e.obj) {
            out.push_str(" reference=\"");
            out.push_str(&relative(path, target));
            out.push_str("\"/>");
            path.pop();
            return;
        }
        emitted.insert(e.obj, path.clone());
        let obj = &self.objs[e.obj];
        write_attrs(&obj.attrs, out);
        match &obj.content {
            Content::Empty => out.push_str("/>"),
            Content::Children(cs) if cs.is_empty() => out.push_str("/>"),
            Content::Text(t) => {
                out.push('>');
                escape_text(t, out);
                out.push_str("</");
                out.push_str(&e.tag);
                out.push('>');
            }
            Content::Children(cs) => {
                out.push('>');
                let mut counts: HashMap<&str, usize> = HashMap::new();
                for c in cs {
                    let i = counts.entry(c.tag.as_str()).or_insert(0);
                    *i += 1;
                    out.push('\n');
                    for _ in 0..=depth {
                        out.push_str("  ");
                    }
                    self.write(c, path, *i, depth + 1, emitted, out);
                }
                out.push('\n');
                for _ in 0..depth {
                    out.push_str("  ");
                }
                out.push_str("</");
                out.push_str(&e.tag);
                out.push('>');
            }
        }
        path.pop();
    }

    // ---- navigation -------------------------------------------------------

    pub fn kids(&self, o: ObjId) -> &[Elem] {
        match &self.objs[o].content {
            Content::Children(v) => v,
            _ => &[],
        }
    }

    pub fn child_elem(&self, o: ObjId, tag: &str) -> Option<&Elem> {
        self.kids(o).iter().find(|e| e.tag == tag)
    }

    pub fn child(&self, o: ObjId, tag: &str) -> Option<ObjId> {
        self.child_elem(o, tag).map(|e| e.obj)
    }

    pub fn kids_tag<'a>(&'a self, o: ObjId, tag: &'a str) -> impl Iterator<Item = ObjId> + 'a {
        self.kids(o)
            .iter()
            .filter(move |e| e.tag == tag)
            .map(|e| e.obj)
    }

    pub fn text_of(&self, o: ObjId) -> Option<&str> {
        match &self.objs[o].content {
            Content::Text(t) => Some(t),
            _ => None,
        }
    }

    pub fn txt(&self, o: ObjId, tag: &str) -> Option<&str> {
        self.child(o, tag).and_then(|c| self.text_of(c))
    }

    /// Attribute of an element: slot metadata first, then the object's data.
    pub fn attr<'a>(&'a self, e: &'a Elem, name: &str) -> Option<&'a str> {
        e.attrs
            .iter()
            .chain(self.objs[e.obj].attrs.iter())
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    // ---- mutation ---------------------------------------------------------

    pub fn new_obj(&mut self, c: Content) -> ObjId {
        self.objs.push(Obj {
            attrs: vec![],
            content: c,
        });
        self.objs.len() - 1
    }

    pub fn set_content(&mut self, o: ObjId, c: Content) {
        self.objs[o].content = c;
    }

    pub fn text_elem(&mut self, tag: &str, val: &str) -> Elem {
        let obj = self.new_obj(Content::Text(val.to_string()));
        Elem {
            tag: tag.into(),
            attrs: vec![],
            obj,
        }
    }

    /// New element; `class` goes on the slot, other attributes on the object.
    pub fn node(&mut self, tag: &str, attrs: &[(&str, &str)], children: Vec<Elem>) -> Elem {
        let obj = self.new_obj(if children.is_empty() {
            Content::Empty
        } else {
            Content::Children(children)
        });
        let (mut slot, mut data) = (vec![], vec![]);
        for (k, v) in attrs {
            let kv = (k.to_string(), v.to_string());
            if SLOT_ATTRS.contains(k) {
                slot.push(kv)
            } else {
                data.push(kv)
            }
        }
        self.objs[obj].attrs = data;
        Elem {
            tag: tag.into(),
            attrs: slot,
            obj,
        }
    }

    pub fn kids_mut(&mut self, o: ObjId) -> &mut Vec<Elem> {
        if !matches!(self.objs[o].content, Content::Children(_)) {
            self.objs[o].content = Content::Children(vec![]);
        }
        match &mut self.objs[o].content {
            Content::Children(v) => v,
            _ => unreachable!(),
        }
    }

    /// Set the text of child `tag`, inserting it at the position given by `order` if missing.
    pub fn set_txt(&mut self, o: ObjId, tag: &str, val: &str, order: &[&str]) {
        if let Some(c) = self.child(o, tag) {
            self.objs[c].content = Content::Text(val.to_string());
        } else {
            let el = self.text_elem(tag, val);
            self.insert_ordered(o, el, order);
        }
    }

    pub fn insert_ordered(&mut self, o: ObjId, el: Elem, order: &[&str]) {
        let rank = |t: &str| order.iter().position(|x| *x == t).unwrap_or(usize::MAX);
        let r = rank(&el.tag);
        let kids = self.kids_mut(o);
        let pos = kids
            .iter()
            .position(|k| rank(&k.tag) > r)
            .unwrap_or(kids.len());
        kids.insert(pos, el);
    }

    pub fn remove_child(&mut self, o: ObjId, tag: &str) {
        if let Content::Children(v) = &mut self.objs[o].content {
            v.retain(|e| e.tag != tag);
        }
    }

    /// Remove every slot in the document that points at `target`.
    pub fn unlink(&mut self, target: ObjId) -> usize {
        let mut n = 0;
        for o in self.objs.iter_mut() {
            if let Content::Children(v) = &mut o.content {
                let before = v.len();
                v.retain(|e| e.obj != target);
                n += before - v.len();
            }
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<client>
  <accounts>
    <account>
      <name>A</name>
      <transactions>
        <account-transaction>
          <uuid>t1</uuid>
          <crossEntry class="buysell">
            <portfolio>
              <name>P</name>
              <referenceAccount reference="../../../../.."/>
              <transactions>
                <portfolio-transaction>
                  <uuid>p1</uuid>
                  <crossEntry class="buysell" reference="../../../.."/>
                </portfolio-transaction>
                <portfolio-transaction>
                  <uuid>p2</uuid>
                  <crossEntry class="buysell">
                    <portfolio reference="../../../.."/>
                    <portfolioTransaction reference="../.."/>
                    <account reference="../../../../../../../.."/>
                    <accountTransaction>
                      <uuid>t2</uuid>
                      <note>a &quot;q&quot; &amp; b</note>
                      <empty></empty>
                    </accountTransaction>
                  </crossEntry>
                </portfolio-transaction>
              </transactions>
            </portfolio>
            <portfolioTransaction reference="../portfolio/transactions/portfolio-transaction"/>
            <account reference="../../../.."/>
            <accountTransaction reference="../.."/>
          </crossEntry>
        </account-transaction>
        <account-transaction reference="../account-transaction/crossEntry/portfolio/transactions/portfolio-transaction[2]/crossEntry/accountTransaction"/>
      </transactions>
      <map/>
    </account>
  </accounts>
  <portfolios>
    <portfolio reference="../../accounts/account/transactions/account-transaction/crossEntry/portfolio"/>
  </portfolios>
</client>"#;

    #[test]
    fn roundtrip_is_identical() {
        let d = Doc::parse(SAMPLE).unwrap();
        assert_eq!(d.to_xml(), SAMPLE);
    }

    #[test]
    fn deleting_the_defining_slot_rehomes_the_object() {
        let mut d = Doc::parse(SAMPLE).unwrap();
        let acc = d
            .child(d.root.obj, "accounts")
            .map(|a| d.child(a, "account").unwrap())
            .unwrap();
        let txs = d.child(acc, "transactions").unwrap();
        let t1 = d.kids(txs)[0].obj;
        let ce = d.child(t1, "crossEntry").unwrap();
        let p1 = d.child(ce, "portfolioTransaction").unwrap();
        d.unlink(t1);
        d.unlink(p1);
        let xml = d.to_xml();
        let d2 = Doc::parse(&xml).unwrap();
        assert_eq!(d2.to_xml(), xml);
        // portfolio still reachable from <portfolios> with its remaining transaction
        let pf = d2
            .child(d2.child(d2.root.obj, "portfolios").unwrap(), "portfolio")
            .unwrap();
        assert_eq!(d2.txt(pf, "name"), Some("P"));
        let ptx: Vec<_> = d2
            .kids_tag(
                d2.child(pf, "transactions").unwrap(),
                "portfolio-transaction",
            )
            .collect();
        assert_eq!(ptx.len(), 1);
        assert_eq!(d2.txt(ptx[0], "uuid"), Some("p2"));
        // referenceAccount still points at the account
        let ra = d2.child(pf, "referenceAccount").unwrap();
        assert_eq!(d2.txt(ra, "name"), Some("A"));
    }

    #[test]
    fn shared_object_keeps_its_data_attributes_when_rehomed() {
        let src = r#"<root>
  <a>
    <amount currency="CHF" amount="100"/>
  </a>
  <b>
    <amount reference="../../a/amount"/>
  </b>
</root>"#;
        let mut d = Doc::parse(src).unwrap();
        let a = d.child(d.root.obj, "a").unwrap();
        d.unlink(a);
        let xml = d.to_xml();
        assert!(
            xml.contains(r#"<amount currency="CHF" amount="100"/>"#),
            "{xml}"
        );
    }

    #[test]
    fn attribute_whitespace_survives() {
        let src = "<r>\n  <x v=\"a&#xa;b&#x9;c\"/>\n</r>";
        let d = Doc::parse(src).unwrap();
        assert_eq!(d.to_xml(), src);
    }
}
