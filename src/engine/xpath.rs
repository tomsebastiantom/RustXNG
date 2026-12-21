//! A small XPath subset that is enough for the declarative engines of
//! SearXNG's `settings.yml` (`engine: xpath`).
//!
//! Supported syntax:
//!
//! * `//tag`, `.//tag`, `./tag`, `/tag`, wildcard `*`
//! * predicates `[@attr]`, `[@attr="v"]`, `[contains(@attr, "v")]`,
//!   `[1]`, `[last()]` (also on a parenthesised path: `(./a/@href)[last()]`)
//! * terminals `/@attr` and `/text()`, otherwise the element text is used
//!
//! Anything else is rejected with an error, never silently mis-parsed.

use std::collections::HashSet;
use std::hash::Hash;

use scraper::{ElementRef, Html};

use crate::engine::xml::{XmlDocument, XmlElement};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Predicate {
    Exists(String),
    Equals(String, String),
    Contains(String, String),
    Position(usize),
    Last,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Step {
    descendant: bool,
    tag: String,
    predicates: Vec<Predicate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Terminal {
    Element,
    Attribute(String),
    Text,
}

/// A parsed XPath expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XPath {
    steps: Vec<Step>,
    terminal: Terminal,
    /// Positions of a parenthesised path: they index the whole result, where
    /// a step's own positions count the siblings under each context node.
    group_positions: Vec<Predicate>,
}

/// A value selected by an XPath expression.
#[derive(Debug, Clone)]
pub enum Node<'a> {
    Element(ElementRef<'a>),
    Text(String),
}

impl<'a> Node<'a> {
    /// The text of the node (element text is collapsed like upstream's
    /// `extract_text`).
    pub fn text(&self) -> String {
        match self {
            Self::Element(element) => crate::engine::util::text(*element),
            Self::Text(text) => crate::engine::util::clean(text),
        }
    }
}

impl XPath {
    /// Parse an expression, e.g. `//div[@class="result"]/a/@href`.
    pub fn parse(expression: &str) -> Result<Self, String> {
        let trimmed = expression.trim();
        if trimmed.is_empty() {
            return Err("empty XPath expression".to_string());
        }
        if trimmed.starts_with('(') {
            let closing = trimmed
                .rfind(")[")
                .ok_or_else(|| format!("unsupported parenthesised XPath {expression:?}"))?;
            let inner = &trimmed[1..closing];
            let suffix = &trimmed[closing + 1..];
            let mut path = XPath::parse(inner)?;
            let predicate = parse_predicate(suffix)?;
            if matches!(predicate, Predicate::Position(_) | Predicate::Last) {
                path.group_positions.push(predicate);
                return Ok(path);
            }
            match path.steps.last_mut() {
                Some(step) => step.predicates.push(predicate),
                None => return Err(format!("nothing to index in {expression:?}")),
            }
            return Ok(path);
        }
        let mut steps = Vec::new();
        let mut terminal = Terminal::Element;
        let mut rest = trimmed;
        // A leading '.' only means "relative to the context node".
        if let Some(stripped) = rest.strip_prefix('.') {
            rest = stripped;
        }
        while !rest.is_empty() {
            let descendant = if let Some(stripped) = rest.strip_prefix("//") {
                rest = stripped;
                true
            } else if let Some(stripped) = rest.strip_prefix('/') {
                rest = stripped;
                false
            } else if steps.is_empty() {
                // "div/a" without a leading slash: descendants of the context.
                true
            } else {
                return Err(format!("unexpected {rest:?} in {expression:?}"));
            };
            if let Some(stripped) = rest.strip_prefix('@') {
                let end = stripped
                    .find(|character: char| {
                        !(character.is_alphanumeric() || "-_:".contains(character))
                    })
                    .unwrap_or(stripped.len());
                terminal = Terminal::Attribute(stripped[..end].to_string());
                break;
            }
            if rest.starts_with("text()") {
                terminal = Terminal::Text;
                break;
            }
            let end = rest
                .find(|character: char| {
                    !(character.is_alphanumeric() || "-_:*".contains(character))
                })
                .unwrap_or(rest.len());
            if end == 0 {
                return Err(format!("missing element name in {expression:?}"));
            }
            let tag = rest[..end].to_string();
            rest = &rest[end..];
            let mut predicates = Vec::new();
            while let Some(after_open) = rest.strip_prefix('[') {
                let closing = find_closing_bracket(after_open)
                    .ok_or_else(|| format!("unclosed predicate in {expression:?}"))?;
                predicates.push(parse_predicate(&format!("[{}]", &after_open[..closing]))?);
                rest = &after_open[closing + 1..];
            }
            steps.push(Step {
                descendant,
                tag,
                predicates,
            });
        }
        if steps.is_empty() && matches!(terminal, Terminal::Element) {
            return Err(format!("no element steps in {expression:?}"));
        }
        Ok(XPath {
            steps,
            terminal,
            group_positions: Vec::new(),
        })
    }

    /// Select the matching values from a document.
    pub fn select<'a>(&self, root: &'a Html) -> Vec<Node<'a>> {
        self.select_in(root.root_element())
    }

    /// Select the matching values from a subtree (used for per-result fields).
    pub fn select_in<'a>(&self, context: ElementRef<'a>) -> Vec<Node<'a>> {
        let nodes = self.walk(vec![context], false).into_iter();
        let mut values: Vec<Node<'a>> = match &self.terminal {
            Terminal::Element => nodes.map(Node::Element).collect(),
            Terminal::Text => nodes
                .map(|node| Node::Text(crate::engine::util::text(node)))
                .collect(),
            Terminal::Attribute(name) => nodes
                .filter_map(|element| element.value().attr(name))
                .map(|value| Node::Text(value.trim().to_string()))
                .collect(),
        };
        apply_positions(&self.group_positions, &mut values);
        values
    }

    /// Select matching values from an XML document (see crate::engine::xml).
    pub fn select_xml<'a>(&self, document: &'a XmlDocument) -> Vec<XmlNode<'a>> {
        self.xml_values(self.walk(document.roots.iter().collect(), true))
    }

    /// Select matching values from an XML subtree (per-result fields).
    pub fn select_xml_in<'a>(&self, context: &'a XmlElement) -> Vec<XmlNode<'a>> {
        self.xml_values(self.walk(vec![context], false))
    }

    fn xml_values<'a>(&self, nodes: Vec<&'a XmlElement>) -> Vec<XmlNode<'a>> {
        let nodes = nodes.into_iter();
        let mut values: Vec<XmlNode<'a>> = match &self.terminal {
            Terminal::Element => nodes.map(XmlNode::Element).collect(),
            Terminal::Text => nodes
                .map(|element| XmlNode::Text(crate::engine::util::clean(&element.full_text())))
                .collect(),
            Terminal::Attribute(name) => nodes
                .filter_map(|element| element.attr(name))
                .map(|value| XmlNode::Text(value.trim().to_string()))
                .collect(),
        };
        apply_positions(&self.group_positions, &mut values);
        values
    }

    /// Elements the steps reach from `start`, unique and in document order.
    ///
    /// `include_start` treats the start nodes as the children of a document
    /// node: `/RDF` selects among them alone, `//RDF` also looks below them.
    fn walk<N: StepNode>(&self, start: Vec<N>, include_start: bool) -> Vec<N> {
        let mut nodes = start.clone();
        let mut nested = false;
        for (index, step) in self.steps.iter().enumerate() {
            let mut selected = Vec::new();
            if index == 0 && include_start {
                step.select_siblings(start.clone(), &mut selected);
                if !step.descendant {
                    nodes = selected;
                    continue;
                }
            }
            // `//tag[1]` is the first match under each parent, so every
            // descendant-or-self node is a context of its own.
            let mut parents = HashSet::new();
            for node in nodes {
                let mut pending = vec![node];
                while let Some(parent) = pending.pop() {
                    if !parents.insert(parent.id()) {
                        continue;
                    }
                    let children = parent.child_elements();
                    if step.descendant {
                        pending.extend(children.iter().rev().copied());
                    }
                    step.select_siblings(children, &mut selected);
                }
            }
            nested |= step.descendant;
            nodes = if nested {
                document_order(&start, selected)
            } else {
                selected
            };
        }
        nodes
    }
}

/// What the step evaluation needs from an HTML or XML element.
trait StepNode: Copy {
    type Id: Eq + Hash;

    fn id(self) -> Self::Id;
    fn child_elements(self) -> Vec<Self>;
    fn is_named(self, tag: &str) -> bool;
    fn attribute(&self, name: &str) -> Option<&str>;
}

impl<'a> StepNode for ElementRef<'a> {
    type Id = *const scraper::node::Element;

    fn id(self) -> Self::Id {
        self.value()
    }

    fn child_elements(self) -> Vec<Self> {
        self.children().filter_map(ElementRef::wrap).collect()
    }

    fn is_named(self, tag: &str) -> bool {
        tag == "*" || self.value().name() == tag
    }

    fn attribute(&self, name: &str) -> Option<&str> {
        self.value().attr(name)
    }
}

impl StepNode for &XmlElement {
    type Id = *const XmlElement;

    fn id(self) -> Self::Id {
        self
    }

    fn child_elements(self) -> Vec<Self> {
        self.children.iter().collect()
    }

    /// Namespace tolerant, so a feed that puts its items in a default
    /// namespace still answers to `//item`.
    fn is_named(self, tag: &str) -> bool {
        self.matches_tag(tag)
    }

    fn attribute(&self, name: &str) -> Option<&str> {
        self.attr(name)
    }
}

/// Sorts `selected` by walking the trees it was selected from.
fn document_order<N: StepNode>(start: &[N], selected: Vec<N>) -> Vec<N> {
    if selected.len() < 2 {
        return selected;
    }
    let mut wanted: HashSet<N::Id> = selected.into_iter().map(N::id).collect();
    let mut ordered = Vec::with_capacity(wanted.len());
    let mut pending: Vec<N> = start.iter().rev().copied().collect();
    while let Some(node) = pending.pop() {
        if wanted.remove(&node.id()) {
            ordered.push(node);
            if wanted.is_empty() {
                break;
            }
        }
        pending.extend(node.child_elements().into_iter().rev());
    }
    ordered
}

/// Applies the positional predicates of a list to one node set.
fn apply_positions<T>(predicates: &[Predicate], nodes: &mut Vec<T>) {
    for predicate in predicates {
        let keep = match predicate {
            Predicate::Position(index) => index.checked_sub(1),
            Predicate::Last => nodes.len().checked_sub(1),
            _ => continue,
        };
        let kept = keep.filter(|&index| index < nodes.len());
        *nodes = kept
            .map(|index| nodes.swap_remove(index))
            .into_iter()
            .collect();
    }
}

/// A value selected from an XML document.
#[derive(Debug, Clone)]
pub enum XmlNode<'a> {
    Element(&'a XmlElement),
    Text(String),
}

impl<'a> XmlNode<'a> {
    /// The text of the node, collapsed like Node::text.
    pub fn text(&self) -> String {
        match self {
            Self::Element(element) => crate::engine::util::clean(&element.full_text()),
            Self::Text(text) => crate::engine::util::clean(text),
        }
    }
}

impl Step {
    /// Adds the elements of one sibling list that satisfy the step.
    ///
    /// Predicates filter in order: `[@a][1]` is the first element with `a`.
    fn select_siblings<N: StepNode>(&self, mut siblings: Vec<N>, selected: &mut Vec<N>) {
        siblings.retain(|node| node.is_named(&self.tag));
        for predicate in &self.predicates {
            match predicate {
                Predicate::Exists(name) => siblings.retain(|node| node.attribute(name).is_some()),
                Predicate::Equals(name, expected) => {
                    siblings.retain(|node| node.attribute(name) == Some(expected.as_str()));
                }
                Predicate::Contains(name, needle) => siblings.retain(|node| {
                    node.attribute(name)
                        .is_some_and(|value| value.contains(needle.as_str()))
                }),
                Predicate::Position(_) | Predicate::Last => {
                    apply_positions(std::slice::from_ref(predicate), &mut siblings);
                }
            }
        }
        selected.append(&mut siblings);
    }
}

fn find_closing_bracket(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    for (index, character) in text.char_indices() {
        match quote {
            Some(active) if character == active => {
                quote = None;
            }
            Some(_) => {}
            None => match character {
                '\'' | '"' => quote = Some(character),
                '[' => depth += 1,
                ']' if depth == 0 => return Some(index),
                ']' => depth -= 1,
                _ => {}
            },
        }
    }
    None
}

fn parse_predicate(text: &str) -> Result<Predicate, String> {
    let inner = text
        .trim()
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(text)
        .trim();
    if inner == "last()" {
        return Ok(Predicate::Last);
    }
    if let Ok(index) = inner.parse::<usize>() {
        return Ok(Predicate::Position(index));
    }
    if let Some(rest) = inner.strip_prefix("contains(") {
        let rest = rest.strip_suffix(')').unwrap_or(rest);
        let (attribute, needle) = split_call_arguments(rest)?;
        let attribute = attribute
            .trim()
            .strip_prefix('@')
            .ok_or_else(|| format!("contains() needs an attribute: {text:?}"))?
            .to_string();
        return Ok(Predicate::Contains(attribute, unquote(&needle)));
    }
    if let Some(attribute) = inner.strip_prefix('@') {
        if let Some((name, value)) = attribute.split_once('=') {
            return Ok(Predicate::Equals(name.trim().to_string(), unquote(value)));
        }
        return Ok(Predicate::Exists(attribute.trim().to_string()));
    }
    Err(format!("unsupported predicate {text:?}"))
}

fn split_call_arguments(text: &str) -> Result<(String, String), String> {
    let mut quote: Option<char> = None;
    for (index, character) in text.char_indices() {
        match quote {
            Some(active) if character == active => quote = None,
            Some(_) => {}
            None => match character {
                '\'' | '"' => quote = Some(character),
                ',' => {
                    return Ok((text[..index].to_string(), text[index + 1..].to_string()));
                }
                _ => {}
            },
        }
    }
    Err(format!("expected two arguments in {text:?}"))
}

fn unquote(value: &str) -> String {
    let trimmed = value.trim();
    trimmed
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|value| value.strip_suffix('\''))
        })
        .unwrap_or(trimmed)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document() -> Html {
        Html::parse_document(
            r#"<html><body>
              <div class="result"><h2><a href="/one">First <b>result</b></a></h2><p class="s">Snippet one</p></div>
              <div class="result"><h2><a href="/two">Second</a></h2><p class="s">Snippet two</p></div>
              <div class="other"><a href="https://third.example">Third</a></div>
            </body></html>"#,
        )
    }

    #[test]
    fn selects_elements_and_attributes() {
        let html = document();
        let results = XPath::parse("//div[@class=\"result\"]").unwrap();
        assert_eq!(results.select(&html).len(), 2);

        let links = XPath::parse("//div[@class=\"result\"]/h2/a/@href").unwrap();
        let values: Vec<String> = links.select(&html).iter().map(Node::text).collect();
        assert_eq!(values, vec!["/one", "/two"]);
    }

    #[test]
    fn supports_contains_and_last_and_indexes() {
        let html = document();
        let contains = XPath::parse("//div[contains(@class, \"res\")]/h2/a").unwrap();
        assert_eq!(contains.select(&html).len(), 2);

        let last = XPath::parse("(//div[@class=\"result\"]/h2/a/@href)[last()]").unwrap();
        assert_eq!(
            last.select(&html)
                .iter()
                .map(Node::text)
                .collect::<Vec<_>>(),
            vec!["/two"]
        );

        let first = XPath::parse("//div[@class=\"result\"][1]/h2/a/@href").unwrap();
        assert_eq!(
            first
                .select(&html)
                .iter()
                .map(Node::text)
                .collect::<Vec<_>>(),
            vec!["/one"]
        );
    }

    #[test]
    fn text_terminals_and_relative_paths() {
        let html = document();
        let title = XPath::parse("//div[@class=\"result\"]/h2/a").unwrap();
        let values: Vec<String> = title.select(&html).iter().map(Node::text).collect();
        assert_eq!(values, vec!["First result", "Second"]);

        let results = XPath::parse("//div[@class=\"result\"]").unwrap();
        let Some(Node::Element(first)) = results.select(&html).into_iter().next() else {
            panic!("no element");
        };
        let snippet = XPath::parse("./p[@class=\"s\"]").unwrap();
        assert_eq!(snippet.select_in(first).len(), 1);
    }

    #[test]
    fn broken_expressions_are_rejected() {
        assert!(XPath::parse("").is_err());
        assert!(XPath::parse("//div[").is_err());
        assert!(XPath::parse("//div[@class=\"x\"]/").is_err());
    }
}
