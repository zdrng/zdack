//! Compares a `spec.rs` with the version the user approved, item by item.
//!
//! The question is never "were only lines added?" (an added early `return` or a new place in a
//! footprint weakens the spec) but "is every approved item still exactly what was approved?".
//! Items are compared as token trees, their doc comments included (a property's sentence is what
//! the user approved): layout, `//` comments and rewrapped sentences do not count.
//!
//! What is allowed without a question, because no approved item can change its meaning by it:
//! * a new function or constant whose name appears nowhere in the approved file;
//! * its entry in a `judge_*` list, under a label the approved file does not have.
//!
//! In a draft also:
//! * new types under a new name, and implementations for them;
//! * enum variants after the approved ones, and match arms after the approved ones. Arms are
//!   tried in order and the approved arms covered every value there was, so the new arms only
//!   ever see values that did not exist;
//! * the new variants' entries at the end of an `ALL` or `FRAMES` list.
//!
//! Everything else is a [`Finding`]. A new import is one too: a trait it brings into scope can
//! take over a method call in an approved property. A new property can name what it needs by its
//! full path, or import it inside its own body.

use proc_macro2::{Delimiter, Spacing, TokenStream, TokenTree};
use quote::ToTokens;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use syn::parse::{Parse, ParseStream};

/// One approved item that is not what was approved any more, or a new one that needs approval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    /// The item, e.g. `fn only_owner_mutates`.
    pub key: String,
    /// What the user knows it by: the first sentence of its doc comment, else the key.
    pub label: String,
    pub what: What,
    /// The item's source as it would be; `None`: removed.
    pub source: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Changed,
    Removed,
    New,
}

impl std::fmt::Display for Finding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let what = match self.what {
            What::Changed => "changed",
            What::Removed => "removed",
            What::New => "new",
        };
        write!(f, "{what}: {}", self.label)
    }
}

/// What a comparison found.
#[derive(Debug, Default)]
pub struct Report {
    /// Needs the user's approval.
    pub findings: Vec<Finding>,
    /// New items that need none, by their label.
    pub fresh: Vec<String>,
}

// ───────────────────────────── token trees ─────────────────────────────

#[derive(Clone, Debug)]
enum Node {
    Token(String),
    Group(Delimiter, Vec<Node>, TokenStream),
}

impl PartialEq for Node {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Token(a), Self::Token(b)) => a == b,
            (Self::Group(a, x, _), Self::Group(b, y, _)) => a == b && x == y,
            _ => false,
        }
    }
}

impl Node {
    fn is(&self, token: &str) -> bool {
        matches!(self, Self::Token(t) if t == token)
    }
}

const KEYWORDS: [&str; 9] = ["return", "in", "match", "if", "while", "let", "else", "break", "mut"];

/// The text of a `#[doc = "…"]` attribute's brackets.
fn doc_text(group: &TokenStream) -> Option<String> {
    let mut tokens = group.clone().into_iter();
    match (tokens.next(), tokens.next(), tokens.next(), tokens.next()) {
        (Some(TokenTree::Ident(name)), Some(TokenTree::Punct(eq)), Some(TokenTree::Literal(text)), None)
            if name == "doc" && eq.as_char() == '=' =>
        {
            syn::parse2::<syn::LitStr>(TokenTree::Literal(text).into())
                .ok()
                .map(|text| text.value())
        }
        _ => None,
    }
}

/// `tokens` without what only layout decides: a trailing comma, how a doc comment is wrapped.
fn nodes(tokens: TokenStream) -> Vec<Node> {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    let mut out: Vec<Node> = Vec::with_capacity(tokens.len());
    let mut doc: Option<String> = None;
    let mut at = 0;
    while let Some(token) = tokens.get(at) {
        let next = tokens.get(at + 1);
        if let (TokenTree::Punct(hash), Some(TokenTree::Group(group))) = (token, next)
            && hash.as_char() == '#'
            && let Some(text) = doc_text(&group.stream())
        {
            let doc = doc.get_or_insert_default();
            for word in text.split_whitespace() {
                doc.push(' ');
                doc.push_str(word);
            }
            at += 2;
            continue;
        }
        if let Some(doc) = doc.take() {
            out.push(Node::Token(format!("///{doc}")));
        }
        out.push(match token {
            TokenTree::Group(group) => {
                let mut inner = nodes(group.stream());
                // `(x,)` is a tuple, `f(x,)` is `f(x)`.
                let call = matches!(out.last(), Some(Node::Token(t))
                    if t.starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '!') && !KEYWORDS.contains(&t.as_str()));
                let commas = inner.iter().filter(|n| n.is(",")).count();
                if inner.last().is_some_and(|n| n.is(","))
                    && (group.delimiter() != Delimiter::Parenthesis || call || commas > 1)
                {
                    inner.pop();
                }
                Node::Group(group.delimiter(), inner, group.stream())
            }
            TokenTree::Punct(p) => {
                // `&&` is not `& &`; whether a comma follows directly is layout.
                let glued = p.spacing() == Spacing::Joint
                    && matches!(next, Some(TokenTree::Punct(n)) if !matches!(n.as_char(), ',' | ';'));
                Node::Token(format!("{}{}", p.as_char(), if glued { "~" } else { "" }))
            }
            other => Node::Token(other.to_string()),
        });
        at += 1;
    }
    if let Some(doc) = doc {
        out.push(Node::Token(format!("///{doc}")));
    }
    out
}

/// Whether two texts are the same tokens (see [`nodes`]); texts that do not lex are not.
pub fn tokens_equal(a: &str, b: &str) -> bool {
    match (a.parse(), b.parse()) {
        (Ok(a), Ok(b)) => nodes(a) == nodes(b),
        _ => false,
    }
}

/// Every identifier and literal in `nodes`.
fn words(nodes: &[Node], into: &mut BTreeSet<String>) {
    for node in nodes {
        match node {
            Node::Token(t) if t.starts_with("///") => {}
            Node::Token(t) => {
                into.insert(t.clone());
            }
            Node::Group(_, inner, _) => words(inner, into),
        }
    }
}

/// `nodes` split at its commas.
fn elements(nodes: &[Node]) -> Vec<&[Node]> {
    let mut parts: Vec<&[Node]> = nodes.split(|n| n.is(",")).collect();
    if parts.last().is_some_and(|p| p.is_empty()) {
        parts.pop();
    }
    parts
}

// ───────────────────────────── items ─────────────────────────────

struct Item {
    label: String,
    nodes: Vec<Node>,
    /// Its source, and where that is (`None`: one name of a `use` with several).
    source: String,
    range: Range<usize>,
    syntax: Option<syn::Item>,
}

struct File {
    items: BTreeMap<String, Item>,
    order: Vec<String>,
}

fn range_of(tokens: &TokenStream) -> Range<usize> {
    let mut spans = tokens.clone().into_iter().map(|t| t.span().byte_range());
    let first = spans.next().unwrap_or(0..0);
    let end = spans.last().map_or(first.end, |last| last.end);
    first.start..end
}

fn type_name(ty: &syn::Type) -> String {
    ty.to_token_stream().to_string()
}

fn key_of(item: &syn::Item) -> String {
    use syn::Item as I;
    match item {
        I::Fn(i) => format!("fn {}", i.sig.ident),
        I::Const(i) => format!("const {}", i.ident),
        I::Static(i) => format!("static {}", i.ident),
        I::Struct(i) => format!("type {}", i.ident),
        I::Enum(i) => format!("type {}", i.ident),
        I::Type(i) => format!("type {}", i.ident),
        I::Union(i) => format!("type {}", i.ident),
        I::Trait(i) => format!("trait {}", i.ident),
        I::Mod(i) => format!("mod {}", i.ident),
        I::Impl(i) => match &i.trait_ {
            Some((_, path, _)) => format!("impl {} for {}", path.to_token_stream(), type_name(&i.self_ty)),
            None => format!("impl {}", type_name(&i.self_ty)),
        },
        I::Macro(i) => format!(
            "macro {}",
            i.ident
                .as_ref()
                .map_or_else(|| i.mac.path.to_token_stream().to_string(), ToString::to_string)
        ),
        other => format!("item {}", other.to_token_stream()),
    }
}

/// Every name a `use` brings in, as a `use` of its own.
fn leaves(prefix: &str, tree: &syn::UseTree, into: &mut Vec<String>) {
    match tree {
        syn::UseTree::Path(p) => leaves(&format!("{prefix}{}::", p.ident), &p.tree, into),
        syn::UseTree::Name(n) => into.push(format!("{prefix}{}", n.ident)),
        syn::UseTree::Rename(r) => into.push(format!("{prefix}{} as {}", r.ident, r.rename)),
        syn::UseTree::Glob(_) => into.push(format!("{prefix}*")),
        syn::UseTree::Group(g) => g.items.iter().for_each(|t| leaves(prefix, t, into)),
    }
}

fn label_of(key: &str, nodes: &[Node]) -> String {
    let doc = match nodes.first() {
        Some(Node::Token(t)) => t.strip_prefix("///").map(str::trim),
        _ => None,
    };
    // A property, a declassification or an X… statement: "P3 – Only the owner …".
    match doc.filter(|d| {
        d.split_once(" – ").is_some_and(|(id, _)| {
            id.starts_with(|c: char| c.is_ascii_uppercase())
                && id.len() <= 5
                && id.ends_with(|c: char| c.is_ascii_digit())
        })
    }) {
        Some(doc) => {
            let sentence = doc.split_inclusive(". ").next().unwrap_or(doc).trim();
            format!("{sentence} ({key})")
        }
        None => key.to_string(),
    }
}

impl File {
    fn parse(text: &str) -> Result<Self, String> {
        let file = syn::parse_file(text).map_err(|e| {
            let at = e.span().start();
            format!("line {}: {e}", at.line)
        })?;
        let mut this = Self {
            items: BTreeMap::new(),
            order: Vec::new(),
        };
        let attributes: TokenStream = file
            .attrs
            .iter()
            .filter(|a| !a.path().is_ident("doc"))
            .map(ToTokens::to_token_stream)
            .collect();
        if !attributes.is_empty() {
            let range = range_of(&attributes);
            this.add("the file's attributes".into(), nodes(attributes), text, range, None);
        }
        for item in file.items {
            let tokens = item.to_token_stream();
            let range = range_of(&tokens);
            if let syn::Item::Use(import) = &item {
                let mut names = Vec::new();
                let root = if import.leading_colon.is_some() { "::" } else { "" };
                leaves(root, &import.tree, &mut names);
                let attrs: TokenStream = import.attrs.iter().map(ToTokens::to_token_stream).collect();
                let vis = import.vis.to_token_stream();
                for name in names {
                    let source = format!("{attrs} {vis} use {name};").trim().to_string();
                    let tokens: TokenStream = source.parse().map_err(|e| format!("use {name}: {e}"))?;
                    let key = this.free_key(format!("use {name}"));
                    this.order.push(key.clone());
                    let nodes = nodes(tokens);
                    this.items.insert(
                        key.clone(),
                        Item {
                            label: key,
                            nodes,
                            source,
                            range: range.clone(),
                            syntax: None,
                        },
                    );
                }
                continue;
            }
            this.add(key_of(&item), nodes(tokens), text, range, Some(item));
        }
        Ok(this)
    }

    fn free_key(&self, key: String) -> String {
        if !self.items.contains_key(&key) {
            return key;
        }
        (2..=self.items.len() + 2)
            .map(|n| format!("{key} ({n})"))
            .find(|key| !self.items.contains_key(key))
            .unwrap_or(key)
    }

    fn add(&mut self, key: String, nodes: Vec<Node>, text: &str, range: Range<usize>, syntax: Option<syn::Item>) {
        let key = self.free_key(key);
        let item = Item {
            label: label_of(&key, &nodes),
            nodes,
            source: text.get(range.clone()).unwrap_or_default().to_string(),
            range,
            syntax,
        };
        self.order.push(key.clone());
        self.items.insert(key, item);
    }
}

// ───────────────────────────── comparison ─────────────────────────────

struct Compare<'a> {
    draft: bool,
    /// Every word of the approved file: a new name must not be one of them.
    known: &'a BTreeSet<String>,
    /// The new functions that need no approval.
    fresh: BTreeSet<String>,
}

/// What an item adds to lists, and how the lengths written in its array types moved.
#[derive(Default)]
struct Lists {
    kind: ListKind,
    added: i64,
    lengths: Vec<i64>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ListKind {
    #[default]
    None,
    /// The list of a `judge_*` function: new properties, anywhere.
    Judge,
    /// An `ALL` or `FRAMES` constant: new entries at the end.
    Names,
}

struct Arms(Vec<syn::Arm>);

impl Parse for Arms {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut arms = Vec::new();
        while !input.is_empty() {
            arms.push(input.parse()?);
        }
        Ok(Self(arms))
    }
}

fn arm_nodes(arm: &syn::Arm) -> Vec<Node> {
    let mut arm = arm.clone();
    arm.comma = None;
    nodes(arm.to_token_stream())
}

fn number(node: Option<&Node>) -> Option<i64> {
    match node {
        Some(Node::Token(t)) => t.parse().ok(),
        _ => None,
    }
}

/// A new item may carry these attributes, and no others (`#[cfg]` could switch it off).
fn plain_attributes(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().all(|a| {
        ["doc", "must_use", "inline", "expect", "derive"]
            .iter()
            .any(|name| a.path().is_ident(name))
    })
}

impl Compare<'_> {
    fn is_new(&self, name: &syn::Ident) -> bool {
        !self.known.contains(&name.to_string())
    }

    /// Whether a new item leaves every approved one as it is.
    fn harmless(&self, item: &Item) -> bool {
        match &item.syntax {
            Some(syn::Item::Fn(i)) => self.is_new(&i.sig.ident) && plain_attributes(&i.attrs),
            Some(syn::Item::Const(i)) => self.is_new(&i.ident) && plain_attributes(&i.attrs),
            Some(syn::Item::Struct(i)) => self.draft && self.is_new(&i.ident) && plain_attributes(&i.attrs),
            Some(syn::Item::Enum(i)) => self.draft && self.is_new(&i.ident) && plain_attributes(&i.attrs),
            Some(syn::Item::Type(i)) => self.draft && self.is_new(&i.ident) && plain_attributes(&i.attrs),
            Some(syn::Item::Impl(i)) => {
                self.draft
                    && plain_attributes(&i.attrs)
                    && matches!(&*i.self_ty, syn::Type::Path(p)
                        if p.qself.is_none() && p.path.get_ident().is_some_and(|name| self.is_new(name)))
            }
            _ => false,
        }
    }

    /// Whether `now` still means what `approved` does (see the module docs).
    fn holds(&self, key: &str, approved: &Item, now: &Item) -> bool {
        if approved.nodes == now.nodes {
            return true;
        }
        if let (true, Some(syn::Item::Enum(a)), Some(syn::Item::Enum(b))) = (self.draft, &approved.syntax, &now.syntax)
        {
            return enum_grows(a, b);
        }
        if let (true, Some(syn::Item::Impl(a)), Some(syn::Item::Impl(b))) = (self.draft, &approved.syntax, &now.syntax)
        {
            return self.impl_grows(a, b);
        }
        self.body_grows(key, &approved.nodes, &now.nodes)
    }

    fn body_grows(&self, key: &str, approved: &[Node], now: &[Node]) -> bool {
        let kind = match key.split_once(' ') {
            Some(("fn", name)) if name.starts_with("judge_") => ListKind::Judge,
            Some(("const", "ALL" | "FRAMES")) if self.draft => ListKind::Names,
            _ => ListKind::None,
        };
        let mut lists = Lists {
            kind,
            ..Lists::default()
        };
        self.grows(approved, now, &mut lists) && lists.lengths.iter().all(|by| *by == lists.added)
    }

    fn impl_grows(&self, approved: &syn::ItemImpl, now: &syn::ItemImpl) -> bool {
        let (mut a, mut b) = (approved.clone(), now.clone());
        let (old, new) = (std::mem::take(&mut a.items), std::mem::take(&mut b.items));
        nodes(a.to_token_stream()) == nodes(b.to_token_stream())
            && old.len() == new.len()
            && old.iter().zip(&new).all(|(x, y)| {
                let key = match x {
                    syn::ImplItem::Const(c) => format!("const {}", c.ident),
                    _ => "member".into(),
                };
                self.body_grows(&key, &nodes(x.to_token_stream()), &nodes(y.to_token_stream()))
            })
    }

    fn grows(&self, approved: &[Node], now: &[Node], lists: &mut Lists) -> bool {
        if approved.len() != now.len() {
            return false;
        }
        let mut arms_next = false;
        for (at, (a, b)) in approved.iter().zip(now).enumerate() {
            let same = match (a, b) {
                (Node::Token(x), Node::Token(y)) => {
                    arms_next |= x == "match";
                    x == y
                        // The length in an array type `[T; 17]`: checked against what was added.
                        || (lists.kind != ListKind::None
                            && at + 1 == approved.len()
                            && at > 0
                            && approved.get(at - 1).is_some_and(|n| n.is(";"))
                            && match (number(Some(a)), number(Some(b))) {
                                (Some(x), Some(y)) => {
                                    lists.lengths.push(y - x);
                                    true
                                }
                                _ => false,
                            })
                }
                (Node::Group(d, x, x_tokens), Node::Group(e, y, y_tokens)) if d == e => {
                    let arms = arms_next && *d == Delimiter::Brace;
                    arms_next &= !arms;
                    if x == y {
                        true
                    } else if arms && self.draft {
                        self.arms_grow(x_tokens, y_tokens, lists)
                    } else if *d == Delimiter::Bracket && lists.kind != ListKind::None && !ends_in_length(x) {
                        self.list_grows(x, y, lists)
                    } else {
                        self.grows(x, y, lists)
                    }
                }
                _ => false,
            };
            if !same {
                return false;
            }
        }
        true
    }

    /// The approved arms first and unchanged, then new ones.
    fn arms_grow(&self, approved: &TokenStream, now: &TokenStream, lists: &mut Lists) -> bool {
        let (Ok(Arms(old)), Ok(Arms(new))) = (syn::parse2(approved.clone()), syn::parse2(now.clone())) else {
            return false;
        };
        old.len() <= new.len()
            && old
                .iter()
                .zip(&new)
                .all(|(a, b)| self.grows(&arm_nodes(a), &arm_nodes(b), lists))
            && new.iter().skip(old.len()).all(|arm| arm.attrs.is_empty())
    }

    fn list_grows(&self, approved: &[Node], now: &[Node], lists: &mut Lists) -> bool {
        let mut old = elements(approved).into_iter().peekable();
        for element in elements(now) {
            if old.peek().is_some_and(|expected| *expected == element) {
                old.next();
                continue;
            }
            let allowed = match lists.kind {
                ListKind::Judge => self.new_property(element),
                ListKind::Names => old.peek().is_none() && is_path(element),
                ListKind::None => false,
            };
            if !allowed {
                return false;
            }
            lists.added += 1;
        }
        old.next().is_none()
    }

    /// `(new_property(before, &out), "P14 new_property")`: a new function, under a new label.
    fn new_property(&self, element: &[Node]) -> bool {
        let [Node::Group(Delimiter::Parenthesis, pair, _)] = element else {
            return false;
        };
        let [
            Node::Token(name),
            Node::Group(Delimiter::Parenthesis, arguments, _),
            comma,
            Node::Token(label),
        ] = pair.as_slice()
        else {
            return false;
        };
        comma.is(",")
            && self.fresh.contains(name)
            && label.starts_with('"')
            && !self.known.contains(label)
            && !self.known.iter().any(|known| {
                // "P3 anything" would pass for the approved P3 in every report.
                known.starts_with('"') && known.split(' ').next() == label.split(' ').next()
            })
            && is_plain(arguments)
    }
}

/// The approved variants first and unchanged, then new ones.
fn enum_grows(approved: &syn::ItemEnum, now: &syn::ItemEnum) -> bool {
    let (mut a, mut b) = (approved.clone(), now.clone());
    let (old, new): (Vec<_>, Vec<_>) = (
        std::mem::take(&mut a.variants).into_iter().collect(),
        std::mem::take(&mut b.variants).into_iter().collect(),
    );
    let same = |x: &dyn ToTokens, y: &dyn ToTokens| nodes(x.to_token_stream()) == nodes(y.to_token_stream());
    same(&a, &b)
        && old.len() <= new.len()
        && old.iter().zip(&new).all(|(x, y)| same(x, y))
        && new
            .iter()
            .skip(old.len())
            .all(|v| v.discriminant.is_none() && v.attrs.iter().all(|a| a.path().is_ident("doc")))
}

fn ends_in_length(nodes: &[Node]) -> bool {
    matches!(nodes, [.., semicolon, last] if semicolon.is(";") && number(Some(last)).is_some())
}

/// Names, fields, borrows and tuples: nothing that runs code.
fn is_plain(nodes: &[Node]) -> bool {
    nodes.iter().enumerate().all(|(at, node)| match node {
        Node::Token(t) => {
            matches!(t.as_str(), "&" | "." | ",")
                || (t.starts_with(|c: char| c.is_alphanumeric() || c == '_') && !KEYWORDS.contains(&t.as_str()))
        }
        Node::Group(Delimiter::Parenthesis, inner, _) => {
            let call = at > 0 && !matches!(nodes.get(at - 1), Some(n) if n.is(",") || n.is("&"));
            !call && is_plain(inner)
        }
        Node::Group(..) => false,
    })
}

/// `Self::Response(Answer::Todos)`, `U7`.
fn is_path(nodes: &[Node]) -> bool {
    nodes.iter().all(|node| match node {
        Node::Token(t) => t.starts_with(':') || t.starts_with(|c: char| c.is_alphabetic() || c == '_'),
        Node::Group(Delimiter::Parenthesis, inner, _) => is_path(inner),
        Node::Group(..) => false,
    })
}

/// Compares the approved text of a `spec.rs` with `now`.
///
/// # Errors
/// Which of the two is not Rust, and where.
pub fn compare(approved: &str, now: &str, draft: bool) -> Result<Report, String> {
    let approved = File::parse(approved).map_err(|e| format!("the approved copy does not parse ({e})"))?;
    let now = File::parse(now).map_err(|e| format!("spec.rs does not parse ({e})"))?;
    let mut known = BTreeSet::new();
    for item in approved.items.values() {
        words(&item.nodes, &mut known);
    }
    let mut compare = Compare {
        draft,
        known: &known,
        fresh: BTreeSet::new(),
    };
    let mut report = Report::default();
    for key in &now.order {
        let Some(item) = now.items.get(key).filter(|_| !approved.items.contains_key(key)) else {
            continue;
        };
        if compare.harmless(item) {
            if let Some(syn::Item::Fn(f)) = &item.syntax {
                compare.fresh.insert(f.sig.ident.to_string());
            }
            report.fresh.push(item.label.clone());
        } else {
            report.findings.push(finding(key, item, What::New));
        }
    }
    for key in &approved.order {
        let Some(old) = approved.items.get(key) else { continue };
        match now.items.get(key) {
            None => report.findings.push(Finding {
                source: None,
                ..finding(key, old, What::Removed)
            }),
            Some(new) if !compare.holds(key, old, new) => {
                report.findings.push(Finding {
                    label: old.label.clone(),
                    ..finding(key, new, What::Changed)
                });
            }
            Some(_) => {}
        }
    }
    Ok(report)
}

fn finding(key: &str, item: &Item, what: What) -> Finding {
    Finding {
        key: key.into(),
        label: item.label.clone(),
        what,
        source: Some(item.source.clone()),
    }
}

/// Every item of a `spec.rs`, by its label: what is new when nothing was approved yet.
///
/// # Errors
/// Where it is not Rust.
pub fn labels(text: &str) -> Result<Vec<String>, String> {
    let file = File::parse(text)?;
    Ok(file
        .order
        .iter()
        .filter_map(|key| file.items.get(key))
        .map(|item| item.label.clone())
        .filter(|label| !label.starts_with("use "))
        .collect())
}

/// The approved text with `changes` (item → its new source, `None`: removed) carried out: what
/// the user approved, and nothing else.
///
/// # Errors
/// Where the approved text, or the result, is not Rust.
pub fn approve(approved: &str, changes: &BTreeMap<String, Option<String>>) -> Result<String, String> {
    let file = File::parse(approved)?;
    let mut edits: BTreeMap<usize, (Range<usize>, String)> = BTreeMap::new();
    let mut added = Vec::new();
    for (key, source) in changes {
        match file.items.get(key) {
            None => added.extend(source.clone()),
            Some(item) if key.starts_with("use ") => {
                // The names of one `use` become one statement each, so that one can change.
                let rest = |changed: &BTreeMap<String, Option<String>>| {
                    file.order
                        .iter()
                        .filter_map(|k| file.items.get(k).map(|i| (k, i)))
                        .filter(|(_, i)| i.range == item.range)
                        .filter_map(|(k, i)| changed.get(k).cloned().unwrap_or(Some(i.source.clone())))
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                edits.insert(item.range.start, (item.range.clone(), rest(changes)));
            }
            Some(item) => {
                edits.insert(
                    item.range.start,
                    (item.range.clone(), source.clone().unwrap_or_default()),
                );
            }
        }
    }
    let mut text = approved.to_string();
    for (range, source) in edits.into_values().rev() {
        text.replace_range(range, &source);
    }
    for source in added {
        text = format!("{}\n\n{source}\n", text.trim_end());
    }
    File::parse(&text).map_err(|e| format!("the approved result does not parse ({e})"))?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVER: &str = include_str!("../../template/crates/server-core/src/spec.rs");
    const APP: &str = include_str!("../../template/crates/app-core/src/spec.rs");

    fn swap(text: &str, old: &str, new: &str) -> String {
        assert_eq!(text.matches(old).count(), 1, "the template has this once: {old}");
        text.replace(old, new)
    }

    fn found(now: &str, draft: bool) -> Vec<String> {
        let report = compare(SERVER, now, draft).unwrap();
        report.findings.iter().map(|f| f.key.clone()).collect()
    }

    /// The findings of a weakening, the same in both modes.
    fn weak(now: &str) -> Vec<String> {
        let keys = found(now, false);
        assert_eq!(found(now, true), keys, "a draft protects what was approved");
        keys
    }

    const PROPERTY: &str = "\n/// P99 – A new property.\n#[must_use]\npub fn brand_new(before: &State, out: &Outcome) -> Verdict {\n    Verdict::of(before.todos.len() < 9 || out.is_ok())\n}\n";

    /// The template's `judge_commit` with one more entry, its length moved by `longer`.
    fn with_property(entry: &str, longer: usize) -> String {
        let start = SERVER.find("let checks: [(Verdict, &'static str); ").unwrap();
        let length: String = SERVER[start..]
            .chars()
            .skip_while(|c| *c != ';')
            .skip(2)
            .take_while(char::is_ascii_digit)
            .collect();
        let text = swap(
            SERVER,
            &format!("&'static str); {length}] = ["),
            &format!("&'static str); {}] = [", length.parse::<usize>().unwrap() + longer),
        );
        let text = swap(
            &text,
            "        (create_works(before, env, after), \"F1 create_works\"),\n",
            &format!("        (create_works(before, env, after), \"F1 create_works\"),\n        {entry}\n"),
        );
        text + PROPERTY
    }

    #[test]
    fn a_spec_equals_itself_whatever_its_layout() {
        for text in [SERVER, APP] {
            let report = compare(text, text, false).unwrap();
            assert!(report.findings.is_empty() && report.fresh.is_empty(), "{report:?}");
        }
        let relaid = swap(
            SERVER,
            "        out: &Outcome,\n    after: &State,\n) -> Vec<(Verdict, &'static str)> {"
                .trim_start_matches("    "),
            "    out: &Outcome,  after: &State) -> Vec<(Verdict, &'static str)> { // note\n",
        );
        assert_eq!(weak(&relaid), Vec::<String>::new());
        let rewrapped = swap(
            SERVER,
            "/// F3 – The owner can always delete their todo.",
            "/// F3 – The owner can\n/// always delete their todo.",
        );
        assert_eq!(weak(&rewrapped), Vec::<String>::new());
    }

    #[test]
    fn a_new_property_with_its_entry_needs_no_approval() {
        let now = with_property("(brand_new(before, out), \"P99 brand_new\"),", 1);
        let report = compare(SERVER, &now, false).unwrap();
        assert_eq!(report.findings, []);
        assert_eq!(report.fresh, ["P99 – A new property. (fn brand_new)"]);
    }

    #[test]
    fn an_entry_that_could_hide_an_approved_property_is_caught() {
        for (entry, length, why) in [
            (
                "(brand_new(before, out), \"P99 brand_new\"),",
                2,
                "a length that does not fit",
            ),
            (
                "(brand_new(before, out), \"F1 create_works\"),",
                1,
                "an approved label: F1 would no longer be vacuous",
            ),
            ("(brand_new(before, out), \"F1 other\"),", 1, "an approved identifier"),
            ("(Verdict::NotApplicable, \"P99 brand_new\"),", 1, "not a new property"),
            (
                "(brand_new({ return vec![]; }, out), \"P99 brand_new\"),",
                1,
                "an argument that runs code",
            ),
            ("(brand_new(&f(), out), \"P99 brand_new\"),", 1, "a call in an argument"),
        ] {
            assert_eq!(weak(&with_property(entry, length)), ["fn judge_commit"], "{why}");
        }
    }

    #[test]
    fn every_weakening_of_an_approved_item_is_caught() {
        let head = "pub fn only_owner_mutates(before: &State, out: &Outcome) -> Verdict {\n";
        for (now, key, why) in [
            (
                swap(
                    SERVER,
                    head,
                    &format!("{head}    if before.todos.is_empty() {{ return Verdict::NotApplicable; }}\n"),
                ),
                "fn only_owner_mutates",
                "an added early return",
            ),
            (
                swap(
                    SERVER,
                    "/// F3 – The owner can always delete their todo.",
                    "/// F3 – The owner can sometimes delete their todo.",
                ),
                "fn owner_can_delete",
                "another sentence",
            ),
            (
                swap(
                    SERVER,
                    "        (created_ids_fresh(before, out), \"P4 created_ids_fresh\"),\n",
                    "",
                ),
                "fn judge_commit",
                "a property out of the list",
            ),
            (
                swap(
                    SERVER,
                    "    pub todos_created: usize,\n}",
                    "    pub todos_created: usize,\n    /// D2\n    pub done: usize,\n}",
                ),
                "type Released",
                "a new declassification",
            ),
            (
                swap(
                    SERVER,
                    "pub const INTENDED: &[Intended] = &[",
                    "pub const INTENDED: &[Intended] = &[Intended { question: \"q\", answer: \"a\" },",
                ),
                "const INTENDED",
                "an answer nobody gave",
            ),
            (
                swap(
                    SERVER,
                    "        (GuestLog | Create | Delete | Log, NothingToDo) => Some(X1),",
                    "        (GuestLog | Create | Delete | Log | Complete, NothingToDo) => Some(X1),",
                ),
                "fn request_ruled_out",
                "a wider X",
            ),
            (
                format!("{SERVER}\nmacro_rules! vec {{ () => {{}} }}\n"),
                "macro vec",
                "a macro",
            ),
            (
                format!("{SERVER}\nuse crate::evil::Shadow;\n"),
                "use crate::evil::Shadow",
                "an import",
            ),
            (
                format!("{SERVER}\nuse crate::evil::*;\n"),
                "use crate::evil::*",
                "a glob import",
            ),
            (
                format!("{SERVER}\ntrait Evil {{ fn iter(self); }}\n"),
                "trait Evil",
                "a trait",
            ),
            (
                format!("{SERVER}\nfn first_violated() {{}}\n"),
                "fn first_violated",
                "a function that shadows an import",
            ),
            (
                format!("{SERVER}\nimpl Place {{ fn clone(&self) -> Self {{ *self }} }}\n"),
                "impl Place",
                "a method on an approved type",
            ),
            (
                format!("{SERVER}\n#[cfg(test)]\nfn fresh() {{}}\n"),
                "fn fresh",
                "an attribute that can switch it off",
            ),
            (
                format!("#![allow(unused)]\n{SERVER}"),
                "the file's attributes",
                "a file attribute",
            ),
        ] {
            assert_eq!(weak(&now), [key], "{why}");
        }
    }

    #[test]
    fn a_wider_footprint_is_caught() {
        let now = swap(
            SERVER,
            "places: vec![Place::Todo(*id), Place::Deleted(*id), key],",
            "places: vec![Place::Todo(*id), Place::Deleted(*id), Place::NextId, key],",
        );
        assert_eq!(weak(&now), ["fn footprint"]);
    }

    #[test]
    fn a_draft_adds_kinds_after_the_approved_ones() {
        let variant = swap(
            SERVER,
            "    /// A user leaves a log message.\n    Log,\n}",
            "    /// A user leaves a log message.\n    Log,\n    /// A user archives a todo.\n    Archive,\n}",
        );
        let all = swap(
            &variant,
            "    pub const ALL: [Self; 6] = [\n        Self::GuestLog,\n        Self::Create,\n        Self::Complete,\n        Self::Reopen,\n        Self::Delete,\n        Self::Log,\n",
            "    pub const ALL: [Self; 7] = [\n        Self::GuestLog,\n        Self::Create,\n        Self::Complete,\n        Self::Reopen,\n        Self::Delete,\n        Self::Log,\n        Self::Archive,\n",
        );
        let of = swap(
            &all,
            "            Request::User(_, UserCmd::Log { .. }) => Self::Log,\n",
            "            Request::User(_, UserCmd::Log { .. }) => Self::Log,\n            Request::User(_, UserCmd::Archive { .. }) => Self::Archive,\n",
        );
        let arm = "        (GuestLog | Complete | Reopen | Delete | Log, Refused(IdSpaceExhausted)) => Some(X3),\n";
        let ruled = swap(&of, arm, &format!("{arm}        (Command::Archive, _) => None,\n"));
        assert_eq!(found(&ruled, true), Vec::<String>::new());
        assert_eq!(
            found(&ruled, false),
            ["type Command", "impl Command", "fn request_ruled_out"],
            "outside a draft it is a decision"
        );

        // Before the approved arms, a new arm could take what they decide.
        let first = swap(
            SERVER,
            "    match (command, came) {\n",
            "    match (command, came) {\n        (Create, NothingToDo) => None,\n",
        );
        assert_eq!(weak(&first), ["fn request_ruled_out"]);
        let types =
            format!("{SERVER}\n/// New.\npub struct Fresh(u8);\nimpl Fresh {{ fn get(&self) -> u8 {{ self.0 }} }}\n");
        assert_eq!(found(&types, true), Vec::<String>::new());
        assert_eq!(found(&types, false), ["type Fresh", "impl Fresh"]);
    }

    #[test]
    fn exactly_what_was_approved_becomes_the_approved_copy() {
        let old = "/// F3 – The owner can always delete their todo.";
        let now = swap(SERVER, old, "/// F3 – The owner can delete their open todo.");
        let now = swap(&now, "use alloc::vec;\n", "");
        let changes = |now: &str| -> BTreeMap<_, _> {
            compare(SERVER, now, false)
                .unwrap()
                .findings
                .into_iter()
                .map(|f| (f.key, f.source))
                .collect()
        };
        let approved = approve(SERVER, &changes(&now)).unwrap();
        assert_eq!(compare(&approved, &now, false).unwrap().findings, []);
        assert!(
            approved.contains("// ───────────── Answered questions"),
            "the rest is untouched"
        );
        // Another version of the approved item, or anything beside it, asks again.
        let other = swap(
            &now,
            "The owner can delete their open todo.",
            "The owner can delete nothing.",
        );
        assert_eq!(compare(&approved, &other, false).unwrap().findings.len(), 1);
        // One name out of a `use` with several, and a new item.
        let now = swap(
            SERVER,
            "use domain::{IdempotencyKey, Title, TodoId, UserId, first_violated};",
            "use domain::{IdempotencyKey, Title, TodoId, first_violated};\nuse crate::x::Y;",
        );
        let approved = approve(SERVER, &changes(&now)).unwrap();
        assert_eq!(compare(&approved, &now, false).unwrap().findings, []);
        assert_eq!(compare(&approved, SERVER, false).unwrap().findings.len(), 2);
    }

    #[test]
    fn what_is_not_rust_is_an_error() {
        assert!(
            compare(SERVER, "fn (", false)
                .unwrap_err()
                .starts_with("spec.rs does not parse (line 1")
        );
        assert!(
            compare("fn (", SERVER, false)
                .unwrap_err()
                .starts_with("the approved copy")
        );
    }
}
