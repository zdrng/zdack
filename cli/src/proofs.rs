//! Function contracts (`kani::requires`, `kani::ensures`, `kani::modifies`) and the assumptions
//! proofs rest on, read from the source: no Kani needed.
//!
//! A contract is part of the specification that stands at its function, so it is compared with
//! what the user approved (`baseline`). A contract without a harness is never checked, and an
//! assumption nobody justified makes a proof say less than it seems to: `zdack proofs` reports
//! both.

use crate::compare::tokens_equal;
use proc_macro2::{TokenStream, TokenTree};
use quote::ToTokens;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use syn::visit::{self, Visit};

const CONTRACT: [&str; 3] = ["requires", "ensures", "modifies"];
/// Whatever makes a prover take something as given (Kani's and Verus' names).
const ASSUMING: [&str; 7] = [
    "assume",
    "any_where",
    "stub",
    "stub_verified",
    "external_body",
    "assume_specification",
    "admit",
];
const REASON: &str = "Assumption:";

/// Function → its contract attributes, one per line.
pub type Contracts = BTreeMap<String, String>;

/// Whether a text could hold a contract: cheap, before it is parsed.
pub fn may_have_contract(text: &str) -> bool {
    CONTRACT.iter().any(|name| text.contains(name))
}

fn has_ident(tokens: TokenStream, names: &[&str]) -> bool {
    tokens.into_iter().any(|token| match token {
        TokenTree::Ident(ident) => names.iter().any(|name| ident == name),
        TokenTree::Group(group) => has_ident(group.stream(), names),
        _ => false,
    })
}

#[derive(Default)]
struct Reader {
    /// The enclosing modules and types.
    scope: Vec<String>,
    contracts: Contracts,
    /// What the harnesses check: `advance`, `Cents::add`.
    checked: Vec<String>,
}

impl Reader {
    fn function(&mut self, name: &syn::Ident, attrs: &[syn::Attribute]) {
        let contract: Vec<String> = attrs
            .iter()
            .filter(|a| !a.path().is_ident("doc") && has_ident(a.meta.to_token_stream(), &CONTRACT))
            .map(|a| a.to_token_stream().to_string())
            .collect();
        if !contract.is_empty() {
            let name = self
                .scope
                .iter()
                .cloned()
                .chain([name.to_string()])
                .collect::<Vec<_>>()
                .join("::");
            let mut key = name.clone();
            let mut n = 2;
            while self.contracts.contains_key(&key) {
                key = format!("{name} ({n})");
                n += 1;
            }
            self.contracts.insert(key, contract.join("\n"));
        }
        for attr in attrs {
            harness(attr.meta.to_token_stream(), &mut self.checked);
        }
    }

    fn within(&mut self, scope: String, visit: impl FnOnce(&mut Self)) {
        self.scope.push(scope);
        visit(self);
        self.scope.pop();
    }
}

/// The path in every `proof_for_contract(path)`, also inside a `cfg_attr`.
fn harness(tokens: TokenStream, into: &mut Vec<String>) {
    let mut named = false;
    for token in tokens {
        match token {
            TokenTree::Group(group) if named => {
                into.push(group.stream().to_string().replace(' ', ""));
                named = false;
            }
            TokenTree::Group(group) => harness(group.stream(), into),
            TokenTree::Ident(ident) => named = ident == "proof_for_contract",
            _ => named = false,
        }
    }
}

impl<'ast> Visit<'ast> for Reader {
    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        self.function(&f.sig.ident, &f.attrs);
        self.within(f.sig.ident.to_string(), |this| visit::visit_item_fn(this, f));
    }
    fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
        self.function(&f.sig.ident, &f.attrs);
        visit::visit_impl_item_fn(self, f);
    }
    fn visit_trait_item_fn(&mut self, f: &'ast syn::TraitItemFn) {
        self.function(&f.sig.ident, &f.attrs);
        visit::visit_trait_item_fn(self, f);
    }
    fn visit_item_impl(&mut self, i: &'ast syn::ItemImpl) {
        let name = i.self_ty.to_token_stream().to_string().replace(' ', "");
        self.within(name, |this| visit::visit_item_impl(this, i));
    }
    fn visit_item_trait(&mut self, t: &'ast syn::ItemTrait) {
        self.within(t.ident.to_string(), |this| visit::visit_item_trait(this, t));
    }
    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        self.within(m.ident.to_string(), |this| visit::visit_item_mod(this, m));
    }
}

fn read(text: &str) -> Result<Reader, String> {
    let file = syn::parse_file(text).map_err(|e| format!("line {}: {e}", e.span().start().line))?;
    let mut reader = Reader::default();
    reader.visit_file(&file);
    Ok(reader)
}

/// The contracts in a Rust source.
///
/// # Errors
/// Where it is not Rust.
pub fn contracts(text: &str) -> Result<Contracts, String> {
    if !may_have_contract(text) {
        return Ok(Contracts::new());
    }
    read(text).map(|reader| reader.contracts)
}

/// Whether two contracts are the same but for layout.
pub fn same(a: &str, b: &str) -> bool {
    tokens_equal(a, b)
}

/// One assumption: its line, its source line, and the reason above it.
struct Assumption {
    line: usize,
    code: String,
    reason: Option<String>,
}

/// The lines that name one of [`ASSUMING`]. Not a definition (`fn assume`) and not a type's own
/// function (`Authenticated::assume`): a prover's names live in modules, which are lower case.
fn assuming_lines(tokens: TokenStream, into: &mut Vec<usize>) {
    let mut before: Vec<String> = Vec::new();
    for token in tokens {
        if let TokenTree::Ident(ident) = &token
            && ASSUMING.iter().any(|name| ident == name)
        {
            let own = match before.as_slice() {
                [.., last] if last == "fn" => true,
                [.., owner, a, b] => a == ":" && b == ":" && owner.starts_with(|c: char| c.is_uppercase()),
                _ => false,
            };
            if !own {
                into.push(ident.span().start().line);
            }
        }
        if let TokenTree::Group(group) = &token {
            assuming_lines(group.stream(), into);
            before.push(String::new());
        } else {
            before.push(token.to_string());
        }
    }
}

fn assumptions(text: &str) -> Result<Vec<Assumption>, String> {
    let tokens: TokenStream = text
        .parse()
        .map_err(|e: proc_macro2::LexError| format!("line {}: {e}", e.span().start().line))?;
    let mut at = Vec::new();
    assuming_lines(tokens, &mut at);
    at.dedup();
    let lines: Vec<&str> = text.lines().collect();
    Ok(at
        .into_iter()
        .map(|line| {
            // The comment block directly above; the reason may run over several lines.
            let mut block: Vec<&str> = lines
                .get(..line - 1)
                .unwrap_or_default()
                .iter()
                .rev()
                .map(|l| l.trim())
                .map_while(|l| {
                    l.strip_prefix("//")
                        .filter(|c| !c.starts_with(['/', '!']))
                        .map(str::trim)
                })
                .collect();
            block.reverse();
            let block = block.join(" ");
            Assumption {
                line,
                code: lines.get(line - 1).map(|l| l.trim().to_string()).unwrap_or_default(),
                reason: block
                    .split_once(REASON)
                    .map(|(_, reason)| reason.trim().to_string())
                    .filter(|reason| !reason.is_empty()),
            }
        })
        .collect())
}

fn sources(dir: &Path, into: &mut Vec<std::path::PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            sources(&path, into)?;
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            into.push(path);
        }
    }
    Ok(())
}

/// Whether a harness that names `checked` checks the function `key` (`Type::method`, `module::f`):
/// a path may leave out leading modules, never the function.
fn names(checked: &str, key: &str) -> bool {
    let (mut a, mut b) = (checked.rsplit("::"), key.split(' ').next().unwrap_or(key).rsplit("::"));
    loop {
        match (a.next(), b.next()) {
            (Some(x), Some(y)) if x == y => {}
            (None, None) => return true,
            // `logic::advance` for a function at the top of logic.rs, or `advance` for one in a
            // module; a type is never left out or added.
            (Some(rest), None) | (None, Some(rest)) => return rest.starts_with(|c: char| c.is_lowercase()),
            _ => return false,
        }
    }
}

/// `zdack proofs <source directory>…`: what to print, and whether every contract has its harness
/// and every assumption its reason.
///
/// # Errors
/// A source that cannot be read or is not Rust.
pub fn check(dirs: &[String]) -> Result<(String, bool), String> {
    let (mut out, mut ok, mut count) = (Vec::new(), true, 0);
    for dir in dirs {
        let mut files = Vec::new();
        sources(Path::new(dir), &mut files)?;
        let (mut found, mut checked) = (Vec::new(), Vec::new());
        for path in files {
            let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let at = |e: String| format!("{}: {e}", path.display());
            let reader = read(&text).map_err(at)?;
            checked.extend(reader.checked);
            found.extend(
                reader
                    .contracts
                    .into_keys()
                    .map(|key| (path.display().to_string(), key)),
            );
            for a in assumptions(&text).map_err(at)? {
                let place = format!("{}:{}", path.display(), a.line);
                if let Some(reason) = a.reason {
                    out.push(format!("  assumed  {place}: {reason}"));
                } else {
                    ok = false;
                    out.push(format!(
                        "  ✗ no reason: {place}: {} (`// {REASON} <why>` belongs directly above)",
                        a.code
                    ));
                }
            }
        }
        for (path, key) in found {
            count += 1;
            if !checked.iter().any(|c| names(c, &key)) {
                ok = false;
                out.push(format!("  ✗ no harness: the contract of `{key}` ({path}) is never checked: add #[kani::proof_for_contract({key})]"));
            }
        }
    }
    if ok {
        out.push(format!(
            "  ✓ {count} contract(s), each with a harness; every assumption has its reason"
        ));
    }
    Ok((out.join("\n"), ok))
}

/// The fields of every `Assumed { … }` in a source: what is taken for granted about a program
/// outside (`E…` properties).
#[derive(Default)]
struct Outside {
    found: Vec<BTreeMap<String, String>>,
}

impl<'ast> Visit<'ast> for Outside {
    fn visit_expr_struct(&mut self, e: &'ast syn::ExprStruct) {
        if e.path.segments.last().is_some_and(|s| s.ident == "Assumed") {
            let field = |f: &syn::FieldValue| {
                let value = match &f.expr {
                    syn::Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Str(text),
                        ..
                    }) => text.value(),
                    _ => String::new(),
                };
                (f.member.to_token_stream().to_string(), value)
            };
            self.found.push(e.fields.iter().map(field).collect());
        }
        visit::visit_expr_struct(self, e);
    }
}

/// `zdack assumed <source directory>…`: one line per `E…`, its name, its program with version,
/// its test and its sentence, separated by tabs.
///
/// # Errors
/// A source that cannot be read, and an entry that does not say all of this in plain strings.
pub fn assumed(dirs: &[String]) -> Result<String, String> {
    let mut out = Vec::new();
    for dir in dirs {
        let mut files = Vec::new();
        sources(Path::new(dir), &mut files)?;
        for path in files.iter().filter(|p| p.ends_with("spec.rs")) {
            let at = |e: String| format!("{}: {e}", path.display());
            let text = fs::read_to_string(path).map_err(|e| at(e.to_string()))?;
            let file = syn::parse_file(&text).map_err(|e| at(e.to_string()))?;
            let mut outside = Outside::default();
            outside.visit_file(&file);
            for entry in outside.found {
                let get = |field: &str| {
                    entry
                        .get(field)
                        .filter(|text| !text.trim().is_empty() && !text.contains(['\t', '\n']))
                        .ok_or_else(|| at(format!("an `Assumed` without a plain text for `{field}`")))
                };
                out.push(format!(
                    "{}\t{} {}\t{}\t{}",
                    get("name")?,
                    get("program")?,
                    get("version")?,
                    get("test")?,
                    get("says")?
                ));
            }
        }
    }
    Ok(out.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOGIC: &str = "#[cfg_attr(kani, kani::ensures(|out: &u32| *out > 1\n    && *out < 9))]\npub fn advance(a: u32) -> u32 { a }\nimpl Cents { #[kani::requires(a > 1)] fn add(a: u8) {} }\n/// It ensures nothing.\nfn plain() {}\n";

    #[test]
    fn contracts_are_found_wherever_a_function_stands() {
        let found = contracts(LOGIC).unwrap();
        assert_eq!(found.keys().collect::<Vec<_>>(), ["Cents::add", "advance"]);
        assert_eq!(contracts("fn plain() {}").unwrap(), Contracts::new());
        assert!(contracts("fn ensures(").is_err());
        let one_line = LOGIC.replace("\n    &&", " &&");
        assert!(same(&found["advance"], &contracts(&one_line).unwrap()["advance"]));
        let weaker = LOGIC.replace(" && *out < 9", "").replace("\n    && *out < 9", "");
        assert!(!same(&found["advance"], &contracts(&weaker).unwrap()["advance"]));
    }

    #[test]
    fn assumptions_about_programs_are_listed_or_refused() {
        let dir = std::env::temp_dir().join(format!("zdack-assumed-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let entry = "const A: Assumed = Assumed { name: \"E1 x\", says: \"It is so.\", program: \"p\", version: \"1.0\", test: \"e1_x\" };";
        let list = |text: &str| {
            fs::write(dir.join("spec.rs"), text).unwrap();
            assumed(&[dir.to_string_lossy().into_owned()])
        };
        assert_eq!(list(entry).unwrap(), "E1 x\tp 1.0\te1_x\tIt is so.");
        assert!(list(&entry.replace("\"e1_x\"", "\"\"")).is_err(), "no test");
        assert!(
            list(&entry.replace("\"1.0\"", "VERSION")).is_err(),
            "not readable without running it"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_harness_names_its_function() {
        for (checked, key, want) in [
            ("advance", "advance", true),
            ("crate::logic::advance", "advance", true),
            ("Cents::add", "Cents::add", true),
            ("Money::add", "Cents::add", false),
            ("advance_all", "advance", false),
            ("Cents::add", "add", false),
            ("add", "Cents::add", false),
        ] {
            assert_eq!(names(checked, key), want, "{checked} {key}");
        }
    }

    #[test]
    fn an_assumption_needs_its_reason_directly_above() {
        let reasons =
            |text: &str| -> Vec<bool> { assumptions(text).unwrap().iter().map(|a| a.reason.is_some()).collect() };
        assert_eq!(
            reasons("fn f() {\n // Assumption: small,\n // by design\n kani::assume(x);\n}"),
            [true]
        );
        assert_eq!(reasons("// Assumption: x\n\nfn f() { kani::assume(x); }"), [false]);
        assert_eq!(reasons("// Assumption:\nfn f() { kani::any_where(x); }"), [false]);
        assert_eq!(
            reasons("use kani::assume as given;"),
            [false],
            "an alias is no way around it"
        );
        assert_eq!(reasons("m! { kani::assume(x) }"), [false], "nor is a macro");
        assert_eq!(
            reasons("/// We assume nothing.\nfn f() { let s = \"assume\"; }"),
            [] as [bool; 0]
        );
    }
}
