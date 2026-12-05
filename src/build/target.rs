use crate::build::{config::ini, exedit};
use crate::config::{Build, BuildType};
use anyhow::{Context, bail};
use std::borrow::Cow;
use std::path::{Path, PathBuf};

pub(super) fn build(dir: &Path, build: &Build, build_type: BuildType) -> anyhow::Result<Vec<PathBuf>> {
    if build.targets().len() == 0 {
        return Ok(Vec::new());
    }

    let is_script = build.is_script();
    let mut output = assemble(build)?;

    if build.newline() == "\r\n" {
        output.replace("\n", "\r\n");
    }

    let bytes = if is_script {
        let (bytes, _, has_unmappable) = build.encoding().encode(&output.script);

        if has_unmappable {
            bail!(
                "failed to encode build output in {}: contains unmappable characters",
                build.encoding().name()
            );
        }

        bytes
    } else {
        Cow::Owned(output.script.into_bytes())
    };

    let dir = dir.join(build_type.as_lowercase());
    let file = dir.join(format!(
        "{}{}{}",
        if build.is_bundled() { "@" } else { "" },
        build.name(),
        build.suffix().unwrap_or_default()
    ));

    tracing::info!("Writing build output to '{}'", file.display());
    crate::fs::write_file(&file, &bytes)?;

    if is_script && build.suffix().is_some_and(|suffix| suffix.ends_with('2')) {
        let file = dir.join(format!("Default.{}.aul2", build.name()));
        tracing::info!("Writing localization template to '{}'", file.display());
        crate::fs::write_file(&file, output.l10n.as_bytes())?;
    }

    Ok(vec![std::path::absolute(&file)?])
}

fn assemble(build: &Build) -> anyhow::Result<exedit::Output> {
    let is_script = build.is_script();
    let include_dirs: Vec<PathBuf> = build.include_dirs().iter().map(PathBuf::from).collect();

    let mut output = exedit::Output::default();

    for target in build.targets() {
        let target = target?;
        let file = Path::new(target.path());

        if !file.is_file() {
            bail!("target file '{}' not found", file.display());
        }

        let bytes = std::fs::read(file).with_context(|| format!("failed to read '{}'", file.display()))?;
        let (src, _, is_malformed) = target.encoding().decode(&bytes);

        if is_malformed {
            bail!(
                "failed to decode target file '{}' as {}: invalid byte sequence",
                file.display(),
                target.encoding().name()
            );
        }

        let src = crate::text::normalize_newlines(src);

        let include_dirs: Cow<'_, [PathBuf]> = if target.include_dirs().is_empty() {
            Cow::Borrowed(&include_dirs)
        } else {
            Cow::Owned(
                target
                    .include_dirs()
                    .iter()
                    .map(PathBuf::from)
                    .chain(include_dirs.iter().cloned())
                    .collect(),
            )
        };

        if is_script {
            output.append(&exedit::build(
                &src,
                &target,
                &include_dirs,
                target.vars(),
                build.is_bundled(),
                build.suffix().unwrap_or_default(),
            )?);
        } else {
            output
                .script
                .push_str(&ini::build(&src, &target, &include_dirs, target.vars())?.text());
        }

        if !output.script.ends_with("\n\n") {
            output.script.push('\n');
        }
    }

    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::build;
    use crate::config::{Build, BuildType};
    use crate::vars::Scope;
    use anyhow::Context;
    use indexmap::IndexMap;
    use std::fs;

    #[test]
    fn writes_single_and_bundled_targets() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let one = dir.path().join("one.lua");
        fs::write(&one, "return 1\n")?;
        let one = one.to_string_lossy().replace('\\', "/");

        let mut spec: Build = serde_json::from_value(serde_json::json!({
            "name": "demo",
            "suffix": "anm2",
            "target": { "path": one.clone() }
        }))?;
        spec.expanded(&Scope::default(), &IndexMap::new())?;

        let files = build(dir.path(), &spec, BuildType::Debug)?;
        assert_eq!(files.len(), 1);
        assert_eq!(
            fs::read_to_string(&files[0]).with_context(|| format!("failed to read '{}'", files[0].display()))?,
            "return 1\r\n\r\n"
        );
        assert_eq!(
            fs::read_to_string(files[0].parent().unwrap().join("Default.demo.aul2")).with_context(|| {
                format!(
                    "failed to read '{}'",
                    files[0].parent().unwrap().join("Default.demo.aul2").display()
                )
            })?,
            "[demo]\r\ndemo=\r\n\r\n[Tips.demo]\r\neffect.name=\r\n\r\n"
        );

        let two = dir.path().join("two.lua");
        fs::write(&two, "return 2\n")?;
        let two = two.to_string_lossy().replace('\\', "/");
        let mut spec: Build = serde_json::from_value(serde_json::json!({
            "name": "demo",
            "suffix": "anm2",
            "target": [
                { "name": "one", "path": one.clone() },
                { "name": "two", "path": two }
            ]
        }))?;
        spec.expanded(&Scope::default(), &IndexMap::new())?;

        let files = build(dir.path(), &spec, BuildType::Release)?;
        assert_eq!(files.len(), 1);
        assert_eq!(
            fs::read_to_string(&files[0]).with_context(|| format!("failed to read '{}'", files[0].display()))?,
            "@one\r\nreturn 1\r\n\r\n@two\r\nreturn 2\r\n\r\n"
        );
        assert_eq!(
            fs::read_to_string(files[0].parent().unwrap().join("Default.demo.aul2")).with_context(|| {
                format!(
                    "failed to read '{}'",
                    files[0].parent().unwrap().join("Default.demo.aul2").display()
                )
            })?,
            "[one@demo]\r\none@demo=\r\n\r\n[Tips.one@demo]\r\neffect.name=\r\n\r\n\
             [two@demo]\r\ntwo@demo=\r\n\r\n[Tips.two@demo]\r\neffect.name=\r\n\r\n"
        );

        let mut spec: Build = serde_json::from_value(serde_json::json!({
            "name": "legacy",
            "suffix": "anm",
            "target": { "path": one.clone() }
        }))?;
        spec.expanded(&Scope::default(), &IndexMap::new())?;
        let files = build(dir.path(), &spec, BuildType::Release)?;
        assert_eq!(files.len(), 1);
        assert!(!files[0].parent().unwrap().join("Default.legacy.aul2").exists());

        let mut spec: Build = serde_json::from_value(serde_json::json!({
            "name": "forced",
            "suffix": "anm2",
            "bundle": true,
            "target": { "name": "one", "path": one }
        }))?;
        spec.expanded(&Scope::default(), &IndexMap::new())?;
        let files = build(dir.path(), &spec, BuildType::Debug)?;
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].file_name().unwrap(), "@forced.anm2");
        assert_eq!(
            fs::read_to_string(&files[0]).with_context(|| format!("failed to read '{}'", files[0].display()))?,
            "@one\r\nreturn 1\r\n\r\n"
        );
        assert_eq!(
            fs::read_to_string(files[0].parent().unwrap().join("Default.forced.aul2")).with_context(|| {
                format!(
                    "failed to read '{}'",
                    files[0].parent().unwrap().join("Default.forced.aul2").display()
                )
            })?,
            "[one@forced]\r\none@forced=\r\n\r\n[Tips.one@forced]\r\neffect.name=\r\n\r\n"
        );

        Ok(())
    }
}
