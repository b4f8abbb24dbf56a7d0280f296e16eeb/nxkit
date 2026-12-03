//! Recompile nxb's retained MSL with the device SDK. The Mac libraries supply only the expected entry-point names.
use crate::Result;
use nxb_pyjson::Value;
use nxb_shader::target::{IOS, TargetConv};
use nxb_tool::{Io, MetalTools, ProcessRegistry, Resolver};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(super) struct Plan {
    sources: BTreeMap<String, PathBuf>,
    libs: BTreeMap<String, BTreeSet<String>>,
    side: BTreeMap<String, Vec<String>>,
    tables: Vec<PathBuf>,
}

fn functions(bytes: &[u8], device: bool) -> Result<BTreeSet<String>> {
    let lib = air_lib::parse(bytes)?;
    let header = lib.header;
    let expected = if device { (1, 0x82) } else { (0x8001, 0x81) };
    if (header.platform, header.os) != expected
        || header.lib_type != 0
        || device && header.os_version > (26, 0)
    {
        return Err("unexpected Metal platform, library type or deployment target".into());
    }
    let mut out = BTreeSet::new();
    for f in lib.functions {
        let name = std::str::from_utf8(f.name())?;
        if name.is_empty() || !out.insert(name.to_owned()) {
            return Err("empty or duplicate Metal entry point".into());
        }
    }
    Ok(out)
}

fn reflection(src: &Path, target: TargetConv, compiler: &str) -> Result<String> {
    let mut v = nxb_pyjson::parse(&fs::read_to_string(src)?)?;
    if !matches!(v, Value::Object(_)) {
        return Err(format!("invalid shader reflection {}", src.display()).into());
    }
    v.set("chain_metal", Value::str(target.record()));
    v.set(
        "chain_compiler",
        Value::str(target.compiler_stamp(compiler)),
    );
    Ok(nxb_pyjson::dumps_indent(&v, 1))
}

impl Plan {
    pub(super) fn read(run: &Path) -> Result<Self> {
        let dir = run.join("shaders");
        let mut p = Plan {
            sources: BTreeMap::new(),
            libs: BTreeMap::new(),
            side: BTreeMap::new(),
            tables: Vec::new(),
        };
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .ok_or("invalid shader filename")?;
            match path.extension().and_then(|s| s.to_str()) {
                Some("metallib") => {
                    p.libs
                        .insert(stem.to_owned(), functions(&fs::read(&path)?, false)?);
                }
                Some("metal") => {
                    p.sources.insert(stem.to_string(), path);
                }
                Some("json" | "tsv" | "txt") => p.tables.push(path),
                _ => return Err(format!("unrecognized shader output {}", path.display()).into()),
            }
        }
        let kept = run.join("shader-src");
        if kept.is_dir() {
            for e in fs::read_dir(kept)? {
                let path = e?.path();
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .ok_or("invalid MSL filename")?
                    .to_owned();
                if path.extension().is_none_or(|x| x != "metal")
                    || p.sources.insert(stem.to_owned(), path).is_some()
                {
                    return Err(format!("ambiguous retained source for {stem}").into());
                }
            }
        }
        if p.libs.is_empty() || dir.join("_b_partial.json").exists() {
            return Err("expected a complete NVN shader build".into());
        }
        if dir.join("_b_build.json").is_file() {
            let report = nxb_pyjson::parse(&fs::read_to_string(dir.join("_b_build.json"))?)?;
            for row in report.as_list().ok_or("invalid shader build report")? {
                let key = row
                    .get("key")
                    .and_then(Value::as_str)
                    .ok_or("missing shader key")?;
                if row.get("st").and_then(Value::as_str) != Some("ok")
                    || !p.libs.contains_key(&format!("{key}_b"))
                {
                    return Err(format!("incomplete nxb shader {key}").into());
                }
            }
        }
        for stem in p.libs.keys() {
            let (key, suffix) = stem.rsplit_once('_').ok_or("invalid shader library name")?;
            if !suffix.starts_with('b')
                || !p.libs.contains_key(&format!("{key}_b"))
                || !dir.join(format!("{key}_b.json")).is_file()
            {
                return Err(format!("missing base library or reflection for {stem}").into());
            }
            if !p.sources.contains_key(stem)
                && !(suffix == "bx" && p.sources.contains_key(&format!("{key}_b")))
            {
                return Err(
                    format!("missing {stem}.metal; prepare this game with NXB_KEEP_MSL=1").into(),
                );
            }
        }
        for stem in p.libs.keys().filter(|s| s.ends_with("_b")) {
            let r = nxb_pyjson::parse(&fs::read_to_string(dir.join(format!("{stem}.json")))?)?;
            let entry = r
                .get("entry")
                .and_then(Value::as_str)
                .ok_or("missing reflected entry")?;
            if !p.libs[stem].contains(entry) {
                return Err(format!("{stem} is missing its reflected entry {entry}").into());
            }
            let mut names = BTreeSet::new();
            for field in ["alpha", "logic"] {
                if let Some(group) = r.get(field) {
                    let entries = group
                        .get("entries")
                        .and_then(Value::as_list)
                        .ok_or_else(|| format!("invalid {field} reflection for {stem}"))?;
                    for name in entries {
                        names.insert(name.as_str().ok_or("invalid reflected entry")?.to_owned());
                    }
                }
            }
            let side = format!("{stem}x");
            if p.libs.get(&side).is_some_and(|lib| !names.is_subset(lib))
                || !names.is_empty() && !p.libs.contains_key(&side)
            {
                return Err(format!("{side} does not match the side entries in reflection").into());
            }
            if let Some(lib) = p.libs.get(&side)
                && !p.sources.contains_key(&side)
            {
                if &names != lib {
                    return Err(format!("split functions in {side} differ from reflection").into());
                }
                p.side.insert(stem.clone(), names.into_iter().collect());
            }
        }
        if let Some(s) = p.sources.keys().find(|s| !p.libs.contains_key(*s)) {
            return Err(format!("orphan MSL source {s}").into());
        }
        Ok(p)
    }

    fn write_lib(&self, out: &Path, stem: &str, bytes: &[u8]) -> Result<()> {
        if self.libs.get(stem) != Some(&functions(bytes, true)?) {
            return Err(format!("device entry points differ for {stem}").into());
        }
        fs::write(out.join(format!("{stem}.metallib")), bytes)?;
        Ok(())
    }

    fn write_unit(&self, out: &Path, stem: &str, bytes: &[u8]) -> Result<()> {
        let side = format!("{stem}x");
        if let Some(names) = self.side.get(stem) {
            let (base, split) = nxb_shader::side::cut(bytes, names)?;
            self.write_lib(out, stem, &base)?;
            self.write_lib(out, &side, &split)
        } else {
            self.write_lib(out, stem, bytes)
        }
    }

    pub(super) fn build(&self, work: &Path, out: &Path) -> Result<()> {
        let target = IOS;
        let resolver = Resolver::from_env();
        let reg = Arc::new(ProcessRegistry::new());
        let tools = MetalTools::for_target(&resolver, target.target, work.to_owned(), reg.clone())?;
        let (version, build) = resolver.sdk_version(target.target, &reg)?;
        let compiler = tools.compiler_id(&version, &build)?;
        let pch = tools.build_pch(
            &target.pch_flags(),
            target.compile_flags,
            &nxb_shader::pch::header(),
            nxb_shader::pch::PROBE,
            work,
        )?;
        fs::create_dir(out)?;
        for (stem, src) in &self.sources {
            let text = fs::read(src)?;
            let key = target.library_key(&compiler, "", &text).finish();
            let cache = work.join(key.to_hex());
            let bytes = if cache.is_file() {
                fs::read(cache)?
            } else {
                let air = tools
                    .compile(target.compile_flags, pch.as_deref(), &text, Io::Pipes)?
                    .0;
                let bytes = tools.link(&air, Io::Pipes)?.0;
                fs::write(&cache, &bytes)?;
                bytes
            };
            self.write_unit(out, stem, &bytes)?;
        }
        for path in &self.tables {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .ok_or("invalid metadata filename")?;
            let dst = out.join(path.file_name().ok_or("invalid metadata filename")?);
            if path.extension().is_some_and(|x| x == "json") && !stem.starts_with('_') {
                if !self.libs.contains_key(stem) {
                    return Err(format!("orphan shader reflection {stem}").into());
                }
                fs::write(dst, reflection(path, target, &compiler)?)?;
            } else {
                fs::copy(path, dst)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use air_lib::{Function, Header, Library};
    use nxb_shader::target::MAC;

    fn fixture(device: bool, names: &[&str]) -> Vec<u8> {
        let header = Header {
            platform: if device { 1 } else { 0x8001 },
            version: (2, 8),
            lib_type: 0,
            os: if device { 0x82 } else { 0x81 },
            os_version: (18, 0),
        };
        let functions = names
            .iter()
            .map(|n| Function::new(n, 1, [2, 7, 3, 2], vec![0; 16]))
            .collect();
        air_lib::write(&Library {
            header,
            functions,
            extension: vec![],
        })
    }

    #[test]
    fn split_source_preserves_both_function_sets_and_device_identity() -> Result<()> {
        let root = std::env::temp_dir().join(format!("nxkit-ios-split-{}", std::process::id()));
        fs::create_dir(&root)?;
        let result = check_split(&root);
        fs::remove_dir_all(root)?;
        result
    }

    fn check_split(root: &Path) -> Result<()> {
        let input = root.join("shaders");
        let output = root.join("device");
        fs::create_dir(&input)?;
        fs::create_dir(&output)?;
        let src = b"fixture MSL";
        fs::write(input.join("test_b.metal"), src)?;
        fs::write(input.join("test_b.metallib"), fixture(false, &["main"]))?;
        fs::write(
            input.join("test_bx.metallib"),
            fixture(false, &["alpha", "logic"]),
        )?;
        let json = input.join("test_b.json");
        fs::write(
            &json,
            r#"{"stage":"ps","entry":"main","alpha":{"entries":["alpha"]},"logic":{"entries":["logic"]},"chain_metal":"old","chain_compiler":"old"}"#,
        )?;
        let p = Plan::read(root)?;
        let device = fixture(true, &["main", "alpha", "logic"]);
        p.write_unit(&output, "test_b", &device)?;
        for s in ["test_b", "test_bx"] {
            assert_eq!(
                functions(&fs::read(output.join(format!("{s}.metallib")))?, true)?,
                p.libs[s]
            );
        }
        assert!(
            p.write_unit(
                &output,
                "test_b",
                &fixture(false, &["main", "alpha", "logic"])
            )
            .is_err()
        );
        assert!(
            p.write_unit(&output, "test_b", &fixture(true, &["main", "alpha"]))
                .is_err()
        );
        let compiler = "fixture compiler";
        let refl = nxb_pyjson::parse(&reflection(&json, IOS, compiler)?)?;
        assert_eq!(refl.get("stage"), Some(&Value::str("ps")));
        assert_eq!(refl.get("chain_metal"), Some(&Value::str(IOS.record())));
        assert_eq!(
            refl.get("chain_compiler"),
            Some(&Value::str(IOS.compiler_stamp(compiler)))
        );
        assert_ne!(MAC.compiler_stamp(compiler), IOS.compiler_stamp(compiler));
        assert_ne!(
            MAC.library_key(compiler, "", src).finish(),
            IOS.library_key(compiler, "", src).finish()
        );
        let correct = fs::read_to_string(&json)?;
        fs::write(&json, correct.replace("\"logic\"]", "\"other\"]"))?;
        assert!(Plan::read(root).is_err());
        fs::write(&json, correct)?;
        fs::remove_file(input.join("test_b.metal"))?;
        assert!(Plan::read(root).is_err());
        Ok(())
    }
}
