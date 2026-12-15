//! LibreOffice dictionaries. Hash inputs are length-prefixed aff, dic and notice.
use crate::i18n::tr;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

const UPDATE: &str =
    "https://raw.githubusercontent.com/avskor/adoctra/master/desktop/assets/spelling/catalog.json";
const SNAPSHOT: &[u8] = include_bytes!("../../../../assets/spelling/catalog.json");
const LIMIT: u64 = 48 * 1024 * 1024;
const MAX_INDEX: u64 = 512 * 1024;

#[derive(Debug, Deserialize)]
struct Manifest {
    revision: String,
    packages: Vec<Package>,
    #[serde(default)]
    legacy: Vec<Package>,
}
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Package {
    pub code: String,
    folder: String,
    notice: Option<String>,
    hash: String,
    size: u64,
    en: String,
    ru: String,
    native: String,
    #[serde(skip)]
    revision: String,
    #[serde(skip)]
    pub cached: bool,
}
fn bundled(code: &str) -> Option<[&'static [u8]; 3]> {
    macro_rules! assets {
        ($code:literal) => {
            Some([
                include_bytes!(concat!("../../../../assets/spelling/", $code, ".aff.gz")),
                include_bytes!(concat!("../../../../assets/spelling/", $code, ".dic.gz")),
                include_bytes!(concat!(
                    "../../../../assets/spelling/README_",
                    $code,
                    ".txt.gz"
                )),
            ])
        };
    }
    match code {
        "ru_RU" => assets!("ru_RU"),
        "en_US" => assets!("en_US"),
        _ => None,
    }
}
fn parse(bytes: &[u8], dir: Option<&Path>) -> io::Result<Vec<Package>> {
    let Manifest {
        revision,
        mut packages,
        legacy,
    } = serde_json::from_slice(bytes)?;
    packages.extend(legacy);
    let hex = |s: &str, n| s.len() == n && s.bytes().all(|c| c.is_ascii_hexdigit());
    let segment = |s: &str| {
        !s.is_empty()
            && s.len() <= 80
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
    };
    let safe_path =
        |s: &str| s.len() <= 200 && s.split('/').all(|part| part.split('.').all(segment));
    let mut codes = std::collections::HashSet::new();
    if !hex(&revision, 40)
        || packages.is_empty()
        || packages.len() > 500
        || packages.iter().any(|p| {
            !segment(&p.code)
                || bundled(&p.code).is_some()
                || !codes.insert(p.code.to_ascii_lowercase())
                || !safe_path(&p.folder)
                || p.notice.as_deref().is_some_and(|s| !safe_path(s))
                || !hex(&p.hash, 64)
                || !(1..=LIMIT).contains(&p.size)
                || [&p.en, &p.ru, &p.native]
                    .iter()
                    .any(|s| s.is_empty() || s.len() > 200 || s.contains(char::is_control))
        })
    {
        return Err(io::Error::other(tr(
            "Неверный формат каталога",
            "Invalid catalog format",
        )));
    }
    for pkg in &mut packages {
        pkg.revision = revision.clone();
    }
    packages.sort_by_cached_key(|p| p.label().to_lowercase());
    for (code, en, ru, size, hash) in [
        (
            "en_US",
            "English (US)",
            "Английский (США)",
            570699,
            "a0881a83b5789ea70421f7d118cd865374a810318fe28f74a191e355e9810a1e",
        ),
        (
            "ru_RU",
            "Russian",
            "Русский",
            3546313,
            "c037be9d22cee6ad396de9f36e18b784a052fd0e0d0bf3178fb01bf562260005",
        ),
    ] {
        packages.insert(
            0,
            Package {
                code: code.into(),
                folder: String::new(),
                notice: None,
                hash: hash.into(),
                size,
                en: en.into(),
                ru: ru.into(),
                native: if code == "ru_RU" {
                    ru.into()
                } else {
                    en.into()
                },
                revision: String::new(),
                cached: false,
            },
        );
    }
    if let Some(dir) = dir {
        for p in &mut packages {
            let path = p.path(dir);
            p.cached = path.is_file()
                && path.with_extension("aff").is_file()
                && path.with_file_name("README.txt").is_file();
        }
    }
    Ok(packages)
}
pub(super) fn load(dir: Option<&Path>) -> Vec<Package> {
    dir.and_then(|d| {
        let bytes = read(fs::File::open(d.join("catalog-v2.json")).ok()?, MAX_INDEX).ok()?;
        parse(&bytes, dir).ok()
    })
    .unwrap_or_else(|| parse(SNAPSHOT, dir).expect("built-in spelling catalog"))
}
pub(super) fn refresh(dir: &Path) -> Result<Vec<Package>, String> {
    update(dir, || download(UPDATE, MAX_INDEX)).map_err(|e| e.to_string())
}
fn update(dir: &Path, fetch: impl FnOnce() -> io::Result<Vec<u8>>) -> io::Result<Vec<Package>> {
    let bytes = fetch()?;
    let packages = parse(&bytes, Some(dir))?;
    fs::create_dir_all(dir)?;
    crate::files::write_atomic(&dir.join("catalog-v2.json"), &bytes)?;
    Ok(packages)
}
fn read(input: impl Read, limit: u64) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    input.take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(data)
}
fn download(url: &str, limit: u64) -> io::Result<Vec<u8>> {
    let response = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .get(url)
        .call()
        .map_err(io::Error::other)?;
    if response.status() != 200 {
        return Err(io::Error::other(format!("HTTP {}", response.status())));
    }
    read(response.into_reader(), limit)
}
impl Package {
    pub fn offline(&self) -> bool {
        bundled(&self.code).is_some()
    }
    pub fn path(&self, dir: &Path) -> PathBuf {
        dir.join(format!("{}-{}", self.code, &self.hash[..12]))
            .join(format!("{}.dic", self.code))
    }
    pub fn label(&self) -> &str {
        if crate::i18n::english() {
            &self.en
        } else {
            &self.ru
        }
    }
    pub fn matches(&self, query: &str) -> bool {
        let norm = |s: &str| s.to_lowercase().replace('_', "-");
        let q = norm(query.trim());
        [&self.en, &self.ru, &self.native, &self.code]
            .iter()
            .any(|s| norm(s).contains(&q))
    }
    pub fn size_text(&self) -> String {
        if self.size < 1048576 {
            format!("{} {}", self.size.div_ceil(1024), tr("КиБ", "KiB"))
        } else {
            format!("{:.1} {}", self.size as f64 / 1048576., tr("МиБ", "MiB"))
        }
    }
    pub fn install(&self, dir: &Path) -> Result<PathBuf, String> {
        self.prepare(dir, |url| download(url, LIMIT))
            .map_err(|e| format!("{} · {e}", self.code))
    }
    fn prepare(
        &self,
        dir: &Path,
        fetch: impl Fn(&str) -> io::Result<Vec<u8>>,
    ) -> io::Result<PathBuf> {
        fs::create_dir_all(dir)?;
        let target = self.path(dir);
        let dest = target.parent().unwrap();
        let names = [
            format!("{}.aff", self.code),
            format!("{}.dic", self.code),
            "README.txt".into(),
        ];
        let verify = |stage: Option<&Path>| -> io::Result<()> {
            let mut total = 0;
            let mut digest = Sha256::new();
            for (i, name) in names.iter().enumerate() {
                let data = if let Some(stage) = stage {
                    let bytes = if let Some(parts) = bundled(&self.code) {
                        read(flate2::read::GzDecoder::new(parts[i]), LIMIT)?
                    } else {
                        let path = if i == 2 {
                            self.notice.clone()
                        } else {
                            Some(format!("{}/{name}", self.folder))
                        };
                        match path {
                            Some(file) => fetch(&format!(
                                "https://raw.githubusercontent.com/LibreOffice/dictionaries/{}/{file}",
                                self.revision
                            ))?,
                            None => Vec::new(),
                        }
                    };
                    fs::write(stage.join(name), &bytes)?;
                    bytes
                } else {
                    read(fs::File::open(dest.join(name))?, LIMIT)?
                };
                total += data.len() as u64;
                digest.update((data.len() as u64).to_le_bytes());
                digest.update(data);
            }
            if total != self.size || format!("{:x}", digest.finalize()) != self.hash {
                return Err(io::Error::other(tr(
                    "Не совпадает контрольная сумма словаря",
                    "Dictionary checksum mismatch",
                )));
            }
            Ok(())
        };
        if dest.try_exists()? {
            verify(None)?;
        } else {
            let stage = tempfile::tempdir_in(dir)?;
            verify(Some(stage.path()))?;
            adoctra_spell::load(&stage.path().join(&names[1]))?;
            if let Err(error) = fs::rename(stage.path(), dest) {
                // Another installer may have published the same package first.
                // Rename errors vary by platform. Only accept a verified copy.
                if !dest.is_dir() {
                    return Err(error);
                }
                verify(None)?;
            }
        }
        Ok(target)
    }
}

// Discover older installations even after their catalog entries have changed.
// A manually selected dictionary outside the managed directory is never a version.
#[derive(Clone, Debug)]
pub(super) struct Version {
    pub code: String,
    pub path: PathBuf,
    pub hash: String,
    pub delete: bool,
}
impl Version {
    fn inspect(folder: &Path) -> Option<Self> {
        if !folder.symlink_metadata().ok()?.is_dir() {
            return None;
        }
        let (code, hash) = folder.file_name()?.to_str()?.rsplit_once('-')?;
        if code.is_empty()
            || !code
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            || hash.len() != 12
            || !hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return None;
        }
        let path = folder.join(format!("{code}.dic"));
        for p in [
            path.clone(),
            path.with_extension("aff"),
            folder.join("README.txt"),
        ] {
            if !p.symlink_metadata().ok()?.is_file() {
                return None;
            }
        }
        Some(Self {
            code: code.into(),
            path,
            hash: hash.into(),
            delete: false,
        })
    }
    fn verified_folder(&self) -> io::Result<&Path> {
        let folder = self.path.parent().unwrap();
        let mut digest = Sha256::new();
        if Self::inspect(folder).is_none() || fs::read_dir(folder)?.count() != 3 {
            return Err(io::Error::other(tr(
                "Состав папки изменён",
                "Directory contents changed",
            )));
        }
        for file in [
            self.path.with_extension("aff"),
            self.path.clone(),
            folder.join("README.txt"),
        ] {
            let bytes = read(fs::File::open(file)?, LIMIT)?;
            digest.update((bytes.len() as u64).to_le_bytes());
            digest.update(bytes);
        }
        if !format!("{:x}", digest.finalize()).starts_with(&self.hash) {
            return Err(io::Error::other(tr(
                "Словарь изменён",
                "Dictionary modified",
            )));
        }
        Ok(folder)
    }
    pub fn uninstall(&self) -> io::Result<()> {
        trash::delete(self.verified_folder()?).map_err(io::Error::other)
    }
}
pub(super) fn versions(dir: &Path) -> Vec<Version> {
    let mut list: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| Version::inspect(&e.ok()?.path()))
        .collect();
    list.sort_by(|a, b| a.path.cmp(&b.path));
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundled_languages_install_and_reopen_offline() {
        let dir = tempfile::tempdir().unwrap();
        for (pkg, word) in load(None).iter().take(2).zip(["слово", "word"]) {
            let offline = |_: &str| panic!("unexpected download");
            let path = pkg.prepare(dir.path(), offline).unwrap();
            assert!(
                load(Some(dir.path()))
                    .iter()
                    .any(|item| item.code == pkg.code && item.cached)
            );
            assert!(adoctra_spell::load(&path).unwrap().check(word));
            assert_eq!(pkg.prepare(dir.path(), offline).unwrap(), path);
            fs::write(&path, "broken").unwrap();
            assert!(pkg.prepare(dir.path(), offline).is_err());
        }
    }
    #[test]
    fn concurrent_install_reuses_only_verified_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut pkg = load(None).into_iter().find(|p| p.code == "en_US").unwrap();
        // Serve bundled data as a remote package so we can pause at the first fetch.
        let parts = bundled(&pkg.code).unwrap();
        pkg.code = "test".into();
        pkg.notice = Some("README.txt".into());
        let fetch = |url: &str| {
            let i = if url.ends_with(".aff") {
                0
            } else if url.ends_with(".dic") {
                1
            } else {
                2
            };
            read(flate2::read::GzDecoder::new(parts[i]), LIMIT)
        };
        for corrupt in [false, true] {
            let root = dir.path().join(corrupt.to_string());
            let result = pkg.prepare(&root, |url| {
                if url.ends_with(".aff") {
                    // A second installer publishes while the first is still downloading.
                    let path = pkg.prepare(&root, fetch)?;
                    if corrupt {
                        fs::write(path, "broken")?;
                    }
                }
                fetch(url)
            });
            if corrupt {
                assert!(result.is_err());
                assert_eq!(fs::read(pkg.path(&root)).unwrap(), b"broken");
            } else {
                assert_eq!(result.unwrap(), pkg.path(&root));
            }
            assert_eq!(fs::read_dir(root).unwrap().count(), 1);
        }
    }

    #[test]
    fn catalog_search_and_safe_updates() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let items = update(d, || Ok(SNAPSHOT.to_vec())).unwrap();
        let es = items.iter().find(|p| p.code == "es_ES").unwrap();
        for q in ["Испанский", "SPANISH", "español", "es-es"] {
            assert!(es.matches(q));
        }
        assert!(!es.matches("русский"));
        for (field, bad) in [
            ("code", "../file"),
            ("folder", "a/.."),
            ("hash", "abcd"),
            ("notice", "https://other"),
            ("code", "ru_RU"),
        ] {
            let mut json: serde_json::Value = serde_json::from_slice(SNAPSHOT).unwrap();
            json["packages"][0][field] = bad.into();
            assert!(update(d, || Ok(serde_json::to_vec(&json)?)).is_err());
            assert_eq!(fs::read(d.join("catalog-v2.json")).unwrap(), SNAPSHOT);
        }
        fs::write(d.join("catalog-v2.json"), "invalid").unwrap();
        assert_eq!(load(Some(d)).len(), items.len());
    }
    #[test]
    fn only_intact_managed_packages_can_be_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = load(None)[1].install(dir.path()).unwrap();
        let mut installed = versions(dir.path());
        assert_eq!(installed.len(), 1);
        let v = installed.pop().unwrap();
        assert_eq!(v.verified_folder().unwrap(), path.parent().unwrap());
        fs::write(&path, "changed").unwrap();
        assert!(v.verified_folder().is_err());
        fs::write(path.with_file_name("other"), "unrelated").unwrap();
        assert!(v.verified_folder().is_err());
        assert!(Version::inspect(dir.path()).is_none());
    }
    #[test]
    fn invalid_download_is_never_published() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(None)[2].prepare(dir.path(), |_| Ok(vec![0])).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
    #[test]
    #[ignore = "requires LibreOffice source archive or access to raw.githubusercontent.com"]
    fn download_catalog() {
        let dir = tempfile::tempdir().unwrap();
        for pkg in load(None).iter().filter(|p| !p.offline()) {
            let path = if let Some(root) = std::env::var_os("ADOCTRA_DICTIONARY_ARCHIVE") {
                let prefix = format!(
                    "https://raw.githubusercontent.com/LibreOffice/dictionaries/{}/",
                    pkg.revision
                );
                pkg.prepare(dir.path(), |url| {
                    fs::read(Path::new(&root).join(url.strip_prefix(&prefix).unwrap()))
                })
                .unwrap()
            } else {
                pkg.install(dir.path()).unwrap()
            };
            if let Some(word) = match pkg.code.as_str() {
                "de_DE_frami" => Some("Wörterbücher"),
                "pl_PL" => Some("książkami"),
                _ => None,
            } {
                assert!(adoctra_spell::load(&path).unwrap().check(word));
            }
            assert_eq!(
                pkg.prepare(dir.path(), |_| panic!("cache miss")).unwrap(),
                path
            );
        }
    }
}
