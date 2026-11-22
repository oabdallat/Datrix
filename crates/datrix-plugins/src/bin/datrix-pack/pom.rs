//! Publisher-side Maven dependency resolution, deliberately small: it follows a driver's compile and
//! runtime dependencies (not optional, test or provided ones) through parent POMs, properties and
//! `dependencyManagement`, honours exclusions, and fails loudly on anything it cannot decide
//! (BOM imports, version ranges) so the publisher lists those jars explicitly instead. The result is
//! only a suggestion for the lock: every jar is still downloaded and pinned by SHA-256 before it ships.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

const MAX_JARS: usize = 40;

#[derive(Default, Clone)]
struct Pom {
    group: String,
    version: String,
    props: BTreeMap<String, String>,
    managed: BTreeMap<String, String>,
    deps: Vec<Raw>,
}

#[derive(Clone)]
struct Raw {
    g: String,
    a: String,
    v: Option<String>,
    scope: String,
    optional: bool,
    classifier: Option<String>,
    kind: String,
    exclusions: Vec<String>,
}

fn child<'a, 'i>(n: roxmltree::Node<'a, 'i>, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
    n.children().find(|c| c.is_element() && c.tag_name().name() == name)
}

fn text(n: roxmltree::Node, name: &str) -> Option<String> {
    child(n, name).and_then(|c| c.text()).map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
}

fn raw_deps(n: roxmltree::Node) -> Vec<Raw> {
    n.children()
        .filter(|d| d.is_element() && d.tag_name().name() == "dependency")
        .map(|d| Raw {
            g: text(d, "groupId").unwrap_or_default(),
            a: text(d, "artifactId").unwrap_or_default(),
            v: text(d, "version"),
            scope: text(d, "scope").unwrap_or_else(|| "compile".into()),
            optional: text(d, "optional").is_some_and(|o| o == "true"),
            classifier: text(d, "classifier"),
            kind: text(d, "type").unwrap_or_else(|| "jar".into()),
            exclusions: child(d, "exclusions")
                .map(|e| e.children().filter(|x| x.is_element()).map(|x| format!("{}:{}", text(x, "groupId").unwrap_or_default(), text(x, "artifactId").unwrap_or_default())).collect())
                .unwrap_or_default(),
        })
        .collect()
}

/// Effective POM: this file merged over its parents (properties, managed versions, group/version).
fn load(g: &str, a: &str, v: &str, get: &mut dyn FnMut(&str, &str, &str) -> Result<String, String>, depth: u32) -> Result<Pom, String> {
    if depth > 8 {
        return Err(format!("{g}:{a}:{v}: parent chain too deep"));
    }
    let xml = get(g, a, v)?;
    let doc = roxmltree::Document::parse(&xml).map_err(|e| format!("{g}:{a}:{v}: bad POM: {e}"))?;
    let root = doc.root_element();
    let mut pom = match child(root, "parent") {
        Some(p) => load(&text(p, "groupId").unwrap_or_default(), &text(p, "artifactId").unwrap_or_default(), &text(p, "version").unwrap_or_default(), get, depth + 1)?,
        None => Pom::default(),
    };
    pom.deps.clear(); // dependencies are not inherited here: only the child's own list is followed
    let parent_version = pom.version.clone();
    pom.group = text(root, "groupId").unwrap_or(if pom.group.is_empty() { g.into() } else { pom.group.clone() });
    pom.version = text(root, "version").unwrap_or(parent_version);
    pom.props.insert("project.version".into(), pom.version.clone());
    pom.props.insert("project.groupId".into(), pom.group.clone());
    if let Some(props) = child(root, "properties") {
        for p in props.children().filter(|c| c.is_element()) {
            pom.props.insert(p.tag_name().name().to_string(), p.text().unwrap_or("").trim().to_string());
        }
    }
    if let Some(dm) = child(root, "dependencyManagement").and_then(|d| child(d, "dependencies")) {
        for d in raw_deps(dm) {
            if d.scope == "import" {
                return Err(format!("{g}:{a}:{v}: imports a BOM; list its jars explicitly instead of using `resolve`"));
            }
            if let Some(ver) = d.v {
                pom.managed.insert(format!("{}:{}", d.g, d.a), ver);
            }
        }
    }
    if let Some(ds) = child(root, "dependencies") {
        pom.deps = raw_deps(ds);
    }
    Ok(pom)
}

fn expand(s: &str, props: &BTreeMap<String, String>) -> Result<String, String> {
    let mut out = s.to_string();
    for _ in 0..6 {
        let Some(i) = out.find("${") else { return Ok(out) };
        let j = out[i..].find('}').ok_or("unterminated ${")? + i;
        let key = &out[i + 2..j];
        let val = props.get(key).or_else(|| props.get(key.trim_start_matches("pom."))).ok_or_else(|| format!("unknown property ${{{key}}}"))?;
        out.replace_range(i..=j, val);
    }
    Err(format!("property nesting too deep in '{s}'"))
}

/// Transitive jars of `root` (`group:artifact:version`), nearest declaration wins, root excluded.
/// `get(group, artifact, version)` returns that artifact's POM text.
pub fn resolve(root: &str, get: &mut dyn FnMut(&str, &str, &str) -> Result<String, String>) -> Result<Vec<String>, String> {
    let p: Vec<&str> = root.split(':').collect();
    if p.len() < 3 {
        return Err(format!("bad coordinates '{root}'"));
    }
    let mut seen: BTreeSet<String> = BTreeSet::from([format!("{}:{}", p[0], p[1])]);
    let mut queue: VecDeque<(String, String, String, Vec<String>)> = VecDeque::from([(p[0].into(), p[1].into(), p[2].into(), vec![])]);
    let mut out = vec![];
    while let Some((g, a, v, excl)) = queue.pop_front() {
        let pom = load(&g, &a, &v, get, 0)?;
        for d in &pom.deps {
            let (dg, da) = (expand(&d.g, &pom.props)?, expand(&d.a, &pom.props)?);
            let key = format!("{dg}:{da}");
            if d.optional || !matches!(d.scope.as_str(), "compile" | "runtime") || d.kind != "jar" || seen.contains(&key) {
                continue;
            }
            if excl.iter().any(|x| x == &key || x == "*:*") {
                continue;
            }
            let ver = match (&d.v, pom.managed.get(&key)) {
                (Some(v), _) | (None, Some(v)) => expand(v, &pom.props)?,
                _ => return Err(format!("{g}:{a}:{v}: no version for {key}")),
            };
            if ver.starts_with(['[', '(']) {
                return Err(format!("{key}: version range '{ver}' is not supported; list the jar explicitly"));
            }
            seen.insert(key);
            let coords = match &d.classifier {
                Some(c) => format!("{dg}:{da}:{ver}:{c}"),
                None => format!("{dg}:{da}:{ver}"),
            };
            if out.len() >= MAX_JARS {
                return Err(format!("{root}: more than {MAX_JARS} dependencies; list the jars explicitly"));
            }
            out.push(coords);
            let mut sub = excl.clone();
            sub.extend(d.exclusions.iter().cloned());
            queue.push_back((dg, da, ver, sub));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn poms() -> BTreeMap<&'static str, &'static str> {
        BTreeMap::from([
            ("org.x:parent:1", r#"<project><groupId>org.x</groupId><version>1</version>
                <properties><e.ver>5.0</e.ver></properties>
                <dependencyManagement><dependencies><dependency><groupId>org.x</groupId><artifactId>managed</artifactId><version>2.2</version></dependency></dependencies></dependencyManagement></project>"#),
            ("org.x:app:1", r#"<project xmlns="http://maven.apache.org/POM/4.0.0"><parent><groupId>org.x</groupId><artifactId>parent</artifactId><version>1</version></parent><artifactId>app</artifactId>
                <dependencies>
                  <dependency><groupId>org.x</groupId><artifactId>b</artifactId><version>1.1</version><exclusions><exclusion><groupId>org.x</groupId><artifactId>f</artifactId></exclusion></exclusions></dependency>
                  <dependency><groupId>org.x</groupId><artifactId>t</artifactId><version>1</version><scope>test</scope></dependency>
                  <dependency><groupId>org.x</groupId><artifactId>o</artifactId><version>1</version><optional>true</optional></dependency>
                  <dependency><groupId>org.x</groupId><artifactId>e</artifactId><version>${e.ver}</version><scope>runtime</scope></dependency>
                  <dependency><groupId>org.x</groupId><artifactId>managed</artifactId></dependency>
                </dependencies></project>"#),
            ("org.x:b:1.1", r#"<project><dependencies><dependency><groupId>org.x</groupId><artifactId>f</artifactId><version>9</version></dependency><dependency><groupId>org.x</groupId><artifactId>g</artifactId><version>3</version></dependency></dependencies></project>"#),
            ("org.x:g:3", "<project/>"),
            ("org.x:e:5.0", "<project/>"),
            ("org.x:managed:2.2", "<project/>"),
        ])
    }

    fn run(root: &str) -> Result<Vec<String>, String> {
        let m = poms();
        resolve(root, &mut |g, a, v| m.get(format!("{g}:{a}:{v}").as_str()).map(|s| s.to_string()).ok_or(format!("missing {g}:{a}:{v}")))
    }

    #[test]
    fn follows_compile_and_runtime_deps_only() {
        let mut got = run("org.x:app:1").unwrap();
        got.sort();
        // test and optional skipped; `f` excluded under b; version from a property and from the parent's management.
        assert_eq!(got, ["org.x:b:1.1", "org.x:e:5.0", "org.x:g:3", "org.x:managed:2.2"]);
    }

    #[test]
    fn refuses_what_it_cannot_decide() {
        let m = BTreeMap::from([("org.x:r:1", "<project><dependencies><dependency><groupId>a</groupId><artifactId>b</artifactId><version>[1,2)</version></dependency></dependencies></project>")]);
        let err = resolve("org.x:r:1", &mut |g, a, v| m.get(format!("{g}:{a}:{v}").as_str()).map(|s| s.to_string()).ok_or("missing".to_string())).unwrap_err();
        assert!(err.contains("range"), "{err}");
    }
}
