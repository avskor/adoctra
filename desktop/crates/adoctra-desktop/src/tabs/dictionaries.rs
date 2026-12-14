//! LibreOffice dictionaries. Hash inputs are length-prefixed aff, dic and notice.
use crate::i18n::tr;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

const REV: &str = "79195b017e6d70151337856c59e7d13d311d6630";
const LIMIT: u64 = 16 * 1024 * 1024;
enum Source {
    Bundled([&'static [u8]; 3]),
    Download {
        folder: &'static str,
        notice: &'static str,
    },
}
pub(super) struct Package {
    pub code: &'static str,
    pub label: &'static str,
    source: Source,
    hash: &'static str,
}
macro_rules! bundled {
    ($code:literal) => {
        Source::Bundled([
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
pub(super) static CATALOG: &[Package] = &[
    Package {
        code: "ru_RU",
        label: "Русский",
        source: bundled!("ru_RU"),
        hash: "c037be9d22cee6ad396de9f36e18b784a052fd0e0d0bf3178fb01bf562260005",
    },
    Package {
        code: "en_US",
        label: "English (US)",
        source: bundled!("en_US"),
        hash: "a0881a83b5789ea70421f7d118cd865374a810318fe28f74a191e355e9810a1e",
    },
    Package {
        code: "en_GB",
        label: "English (UK)",
        source: Source::Download {
            folder: "en",
            notice: "README_en_GB.txt",
        },
        hash: "c2e3d4da558deb1f9ddfaad2d35837abf6928560285a441d6b62852af82da772",
    },
    Package {
        code: "es_ES",
        label: "Español",
        source: Source::Download {
            folder: "es",
            notice: "README_hunspell_es.txt",
        },
        hash: "0f6c4c10adee9b3cb0fb2492909a948c61fc174fd2120c99593295ef8acf26b7",
    },
    Package {
        code: "fr",
        label: "Français",
        source: Source::Download {
            folder: "fr_FR/dictionaries",
            notice: "README_dict_fr.txt",
        },
        hash: "1146d95fa8910ea884692e65abd4880dc923407c0ab696a59f8e2969b9f3b517",
    },
    Package {
        code: "it_IT",
        label: "Italiano",
        source: Source::Download {
            folder: "it_IT",
            notice: "README_it_IT.txt",
        },
        hash: "988860913f5e44e571892da422a14efb737efe86b666a8a6a64681795bb6c9ed",
    },
    Package {
        code: "uk_UA",
        label: "Українська",
        source: Source::Download {
            folder: "uk_UA",
            notice: "README_uk_UA.txt",
        },
        hash: "d0d1d19c1c6bf173927d9caacfbe95456e9e01e42a58a38ffcfccd06c9474468",
    },
];

fn read(input: impl Read) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    input.take(LIMIT + 1).read_to_end(&mut data)?;
    if data.len() as u64 > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(data)
}
fn download(url: &str) -> io::Result<Vec<u8>> {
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
    read(response.into_reader())
}
impl Package {
    pub fn offline(&self) -> bool {
        matches!(self.source, Source::Bundled(_))
    }
    pub fn install(&self, dir: &Path) -> Result<PathBuf, String> {
        self.prepare(dir, download)
            .map_err(|e| format!("{} · {e}", self.code))
    }
    fn prepare(
        &self,
        dir: &Path,
        fetch: impl Fn(&str) -> io::Result<Vec<u8>>,
    ) -> io::Result<PathBuf> {
        fs::create_dir_all(dir)?;
        let dest = dir.join(format!("{}-{}", self.code, &self.hash[..12]));
        let names = [
            format!("{}.aff", self.code),
            format!("{}.dic", self.code),
            "README.txt".into(),
        ];
        let stage = if dest.try_exists()? {
            None
        } else {
            Some(tempfile::tempdir_in(dir)?)
        };
        let mut digest = Sha256::new();
        for (i, name) in names.iter().enumerate() {
            let data = if let Some(stage) = &stage {
                let bytes = match &self.source {
                    Source::Bundled(parts) => read(flate2::read::GzDecoder::new(parts[i]))?,
                    Source::Download { folder, notice } => {
                        let file = if i == 2 { *notice } else { name.as_str() };
                        fetch(&format!(
                            "https://raw.githubusercontent.com/LibreOffice/dictionaries/{REV}/{folder}/{file}"
                        ))?
                    }
                };
                fs::write(stage.path().join(name), &bytes)?;
                bytes
            } else {
                read(fs::File::open(dest.join(name))?)?
            };
            digest.update((data.len() as u64).to_le_bytes());
            digest.update(data);
        }
        if format!("{:x}", digest.finalize()) != self.hash {
            return Err(io::Error::other(tr(
                "Не совпадает контрольная сумма словаря",
                "Dictionary checksum mismatch",
            )));
        }
        if let Some(stage) = stage {
            adoctra_spell::load(&stage.path().join(&names[1]))?;
            fs::rename(stage.path(), &dest)?;
        }
        Ok(dest.join(&names[1]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundled_languages_install_and_reopen_offline() {
        let dir = tempfile::tempdir().unwrap();
        for (pkg, word) in CATALOG.iter().take(2).zip(["слово", "word"]) {
            let offline = |_: &str| panic!("unexpected download");
            let path = pkg.prepare(dir.path(), offline).unwrap();
            assert!(adoctra_spell::load(&path).unwrap().check(word));
            assert_eq!(pkg.prepare(dir.path(), offline).unwrap(), path);
            fs::write(&path, "broken").unwrap();
            assert!(pkg.prepare(dir.path(), offline).is_err());
        }
    }
    #[test]
    fn invalid_download_is_never_published() {
        let dir = tempfile::tempdir().unwrap();
        assert!(CATALOG[2].prepare(dir.path(), |_| Ok(vec![0])).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
    #[test]
    #[ignore = "requires access to raw.githubusercontent.com"]
    fn download_catalog() {
        let dir = tempfile::tempdir().unwrap();
        for pkg in CATALOG.iter().filter(|p| !p.offline()) {
            let path = pkg.install(dir.path()).unwrap();
            assert_eq!(
                pkg.prepare(dir.path(), |_| panic!("cache miss")).unwrap(),
                path
            );
        }
    }
}
