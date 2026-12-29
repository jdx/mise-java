use std::collections::HashSet;

use crate::{
    http::HTTP,
    jvm::{JvmData, vendor::anchors_from_doc},
};
use jdx_err::{Result, WrapErr};
use log::{debug, warn};
use rayon::iter::{IntoParallelIterator, IntoParallelRefIterator, ParallelIterator};
use scraper::{Html, Selector};
use xx::regex;

use super::{AnchorElement, Vendor, normalize_architecture, normalize_os, normalize_version};

#[derive(Clone, Copy, Debug)]
pub struct Oracle {}

#[derive(Debug, PartialEq)]
struct FileNameMeta {
    arch: String,
    ext: String,
    os: String,
    version: String,
}

impl Vendor for Oracle {
    fn get_name(&self) -> String {
        "oracle".to_string()
    }

    fn fetch_data(&self, jvm_data: &mut HashSet<JvmData>) -> Result<()> {
        let anchors = fetch_anchors(&build_urls(), |url| HTTP.get_text(url))?;
        jvm_data.extend(map_releases(anchors)?);
        Ok(())
    }

    // `/latest/` links serve a newer build after every release, so rows stored
    // for them have a wrong version and checksum.
    fn obsolete_url_pattern(&self) -> Option<&'static str> {
        Some("https://download.oracle.com/java/%/latest/%")
    }
}

/// Downloads the release pages and returns their download links.
///
/// Fails if any page cannot be fetched: an `Ok` result lets stored rows be
/// deleted, so it must not stand for a partial scrape.
fn fetch_anchors(urls: &[String], get_text: impl Fn(&str) -> Result<String> + Sync) -> Result<Vec<AnchorElement>> {
    let pages = urls
        .par_iter()
        .map(|url| {
            let html = get_text(url).wrap_err_with(|| format!("error fetching releases from {url}"))?;
            Ok(anchors_from_page(&html))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(pages.into_iter().flatten().collect())
}

fn anchors_from_page(html: &str) -> Vec<AnchorElement> {
    let document = Html::parse_document(html);
    let latest_versions = extract_latest_versions(&document);
    anchors_from_doc(&document, "a:is([href$='.dep'], [href$='.dmg'], [href$='.exe'], [href$='.msi'], [href$='.rpm'], [href$='.tar.gz'], [href$='.zip'])")
        .into_iter()
        .filter_map(|mut anchor| {
            replace_with_latest_version(&mut anchor, &latest_versions);
            // A `/latest/` link changes content with every release, so it
            // cannot be published without knowing which version it is now.
            if anchor.href.contains("/latest/") {
                warn!("[oracle] no version found for {}", anchor.href);
                return None;
            }
            Some(anchor)
        })
        .collect()
}

/// Maps download links to releases.
///
/// Fails if there are none, which means the pages no longer look as expected.
fn map_releases(anchors: Vec<AnchorElement>) -> Result<Vec<JvmData>> {
    let releases = anchors
        .into_par_iter()
        .filter(|a| !a.href.contains("graalvm-"))
        .flat_map(|anchor| match map_release(&anchor) {
            Ok(release) => vec![release],
            Err(e) => {
                warn!("[oracle] {e}");
                vec![]
            }
        })
        .collect::<Vec<_>>();
    jdx_err::ensure!(!releases.is_empty(), "no releases found on the release pages");
    Ok(releases)
}

fn map_release(a: &AnchorElement) -> Result<JvmData> {
    let name = file_name(a)?;
    let filename_meta = meta_from_name(&name)?;
    let sha256_url = format!("{}.sha256", a.href.clone());
    let sha256 = match HTTP.get_text(&sha256_url) {
        Ok(sha256) => sha256.split_whitespace().next().map(|s| format!("sha256:{s}")),
        Err(_) => {
            warn!("[oracle] unable to find SHA256 for {name}");
            None
        }
    };

    Ok(JvmData {
        architecture: normalize_architecture(&filename_meta.arch),
        checksum: sha256.clone(),
        checksum_url: Some(sha256_url),
        features: None,
        filename: name.to_string(),
        file_type: filename_meta.ext,
        image_type: "jdk".to_string(),
        java_version: normalize_version(&filename_meta.version),
        jvm_impl: "hotspot".to_string(),
        os: normalize_os(&filename_meta.os),
        release_type: "ga".to_string(),
        url: a.href.clone(),
        version: normalize_version(&filename_meta.version),
        vendor: "oracle".to_string(),
        ..Default::default()
    })
}

fn file_name(a: &AnchorElement) -> Result<String> {
    // Archive pages put a trailing space in the text of the Linux aarch64 links.
    a.name
        .trim()
        .split('/')
        .next_back()
        .map(str::to_string)
        .ok_or_else(|| jdx_err::err!("no name found"))
}

fn extract_latest_versions(document: &Html) -> Vec<String> {
    let mut versions = HashSet::new();
    let h_id = Selector::parse("h3[id^='java']").unwrap();
    document.select(&h_id).for_each(|h| {
        let text = h.text().collect::<String>();
        // "27", "25.0.5" and "25.0.5.1" are all versions Oracle releases.
        let re = regex!(r"Development\s+Kit\s+(?<version>\d+(?:\.\d+)*)");
        for cap in re.captures_iter(text.as_str()) {
            if let Some(version) = cap.name("version") {
                versions.insert(version.as_str().to_string());
            }
        }
    });
    versions.into_iter().collect()
}

fn replace_with_latest_version(anchor: &mut AnchorElement, latest_versions: &[String]) {
    if anchor.href.contains("/latest/") {
        // Update both name and href to use the latest version
        if let Some(v) = latest_versions.iter().find(|v| {
            let major = v.split('.').next().unwrap_or("");
            anchor.name.contains(&format!("jdk-{major}_"))
        }) {
            let major = v.split('.').next().unwrap_or("");
            let new_name = anchor.name.replace(&format!("jdk-{major}_"), &format!("jdk-{}_", v));
            let new_href = anchor
                .href
                .replace("/latest/", "/archive/")
                .replace(&format!("jdk-{major}_"), &format!("jdk-{}_", v));
            anchor.name = new_name;
            anchor.href = new_href;
        }
    }
}

fn meta_from_name(name: &str) -> Result<FileNameMeta> {
    debug!("[oracle] parsing name: {name}");
    let capture =
        regex!(r"^jdk-([0-9+.]{2,})_(linux|macos|windows)-(x64|aarch64)_bin\.(dep|dmg|exe|msi|rpm|tar\.gz|zip)$")
            .captures(name)
            .ok_or_else(|| jdx_err::err!("regular expression did not match for {}", name))?;

    let version = capture.get(1).unwrap().as_str().to_string();
    let os = capture.get(2).unwrap().as_str().to_string();
    let arch = capture.get(3).unwrap().as_str().to_string();
    let ext = capture.get(4).unwrap().as_str().to_string();

    Ok(FileNameMeta { arch, ext, os, version })
}

fn build_urls() -> Vec<String> {
    let mut urls = vec!["https://www.oracle.com/java/technologies/downloads/".to_string()];
    for version in 17..=27 {
        urls.push(format!(
            "https://www.oracle.com/java/technologies/javase/jdk{version}-archive-downloads.html"
        ));
    }
    urls
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn test_map_releases_fails_without_releases() {
        let unparsable = AnchorElement {
            name: "readme.zip".to_string(),
            href: "https://example.com/readme.zip".to_string(),
        };

        assert!(map_releases(vec![]).is_err());
        assert!(map_releases(vec![unparsable]).is_err());
    }

    #[test]
    fn test_fetch_anchors_fails_when_a_page_fails() {
        let urls = ["ok".to_string(), "down".to_string()];
        let result = fetch_anchors(&urls, |url| match url {
            "ok" => Ok(r#"<a href="jdk-21_linux-x64_bin.tar.gz">jdk</a>"#.to_string()),
            _ => Err(jdx_err::err!("503 Service Unavailable")),
        });

        assert!(result.is_err());
    }

    #[test]
    fn test_replace_with_latest_version() {
        for (actual, expected) in [
            (
                "https://download.oracle.com/java/24/latest/jdk-24_linux-aarch64_bin.tar.gz",
                "https://download.oracle.com/java/24/archive/jdk-24.0.1_linux-aarch64_bin.tar.gz",
            ),
            (
                "https://download.oracle.com/java/21/latest/jdk-21_linux-aarch64_bin.tar.gz",
                "https://download.oracle.com/java/21/archive/jdk-21.0.7_linux-aarch64_bin.tar.gz",
            ),
            (
                "https://download.oracle.com/java/25/latest/jdk-25_linux-aarch64_bin.tar.gz",
                "https://download.oracle.com/java/25/archive/jdk-25.0.5.1_linux-aarch64_bin.tar.gz",
            ),
            (
                "https://download.oracle.com/java/27/latest/jdk-27_linux-aarch64_bin.tar.gz",
                "https://download.oracle.com/java/27/archive/jdk-27_linux-aarch64_bin.tar.gz",
            ),
        ] {
            let mut anchor = AnchorElement {
                href: actual.to_string(),
                name: actual.to_string(),
            };
            let latest_versions = ["21.0.7", "24.0.1", "25.0.5.1", "27"].map(String::from);
            replace_with_latest_version(&mut anchor, &latest_versions);
            assert_eq!(anchor.href, expected);
            // map_release reads the version from the name's last segment.
            assert_eq!(anchor.name.rsplit('/').next(), expected.rsplit('/').next());
        }
    }

    #[test]
    fn test_extract_latest_versions() {
        let html = r#"
            <html>
                <body>
                    <h3 id="java27">Java SE Development Kit 27 downloads</h3>
                    <h3 id="java25">Java SE Development Kit 25.0.5.1 downloads</h3>
                    <h3 id="java24">Java SE Development Kit 24.0.1 downloads</h3>
                </body>
            </html>
        "#;
        let document = Html::parse_document(html);
        let versions = extract_latest_versions(&document);
        assert_eq!(versions.len(), 3);
        for version in ["27", "25.0.5.1", "24.0.1"] {
            assert!(versions.iter().any(|i| i == version), "missing {version}");
        }
    }

    #[test]
    fn test_file_name_ignores_surrounding_whitespace() {
        let href = "https://download.oracle.com/java/25/archive/jdk-25.0.5_linux-aarch64_bin.tar.gz";
        let anchor = AnchorElement {
            href: href.to_string(),
            name: format!("{href} "),
        };
        let name = file_name(&anchor).unwrap();
        assert_eq!(name, "jdk-25.0.5_linux-aarch64_bin.tar.gz");
        assert!(meta_from_name(&name).is_ok());
    }

    #[test]
    fn test_meta_from_name() {
        for (actual, expected) in [
            (
                "jdk-17.0.7_linux-aarch64_bin.tar.gz",
                FileNameMeta {
                    arch: "aarch64".to_string(),
                    ext: "tar.gz".to_string(),
                    os: "linux".to_string(),
                    version: "17.0.7".to_string(),
                },
            ),
            (
                "jdk-21_macos-aarch64_bin.tar.gz",
                FileNameMeta {
                    arch: "aarch64".to_string(),
                    ext: "tar.gz".to_string(),
                    os: "macos".to_string(),
                    version: "21".to_string(),
                },
            ),
            (
                "jdk-23_windows-x64_bin.zip",
                FileNameMeta {
                    arch: "x64".to_string(),
                    ext: "zip".to_string(),
                    os: "windows".to_string(),
                    version: "23".to_string(),
                },
            ),
        ] {
            assert_eq!(meta_from_name(actual).unwrap(), expected);
        }

        for invalid_name in [
            "graalvm-jdk-21_linux-aarch64_bin.tar.gz", // Unexpected graalvm prefix
            "jdk-21.0.4_linux_bin.tar.gz",             // Missing architecture
            "jdk-21.0.4_linux-aarch64.tar.gz",         // Missing '_bin' in name
            "jdk-21.0.4_linux-aarch64_bin.unknown",    // Unsupported extension
            "jdk-21.0.4_unknown-aarch64_bin.tar.gz",   // Unsupported OS
            "jdk-21.0.4_linux-unknown_bin.tar.gz",     // Unsupported architecture
        ] {
            assert!(
                meta_from_name(invalid_name).is_err(),
                "Expected an error for invalid file name: {invalid_name}",
            );
        }
    }
}
