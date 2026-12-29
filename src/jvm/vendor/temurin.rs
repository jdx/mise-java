use std::collections::HashSet;

use indoc::formatdoc;
use jdx_err::Result;
use jiff::{Timestamp, civil::DateTime, tz::TimeZone};
use log::debug;
use rayon::iter::IntoParallelIterator;
use rayon::iter::ParallelIterator;
use serde::{Deserialize, Serialize};

use crate::{http::HTTP, jvm::JvmData};

use super::{Vendor, get_extension, normalize_architecture, normalize_os, normalize_version};

#[derive(Clone, Copy, Debug)]
pub struct Temurin {}

impl Vendor for Temurin {
    fn get_name(&self) -> String {
        "temurin".to_string()
    }

    fn fetch_data(&self, jvm_data: &mut HashSet<JvmData>) -> Result<()> {
        // get available releases
        // https://api.adoptium.net/v3/info/available_releases
        let api_releases_url = "https://api.adoptium.net/v3/info/available_releases";
        debug!("[temurin] fetching releases [{api_releases_url}]");
        let releases = HTTP.get_json::<AvailableReleases, _>(api_releases_url)?;

        // get meta data for a specific release
        // https://api.adoptium.net/v3/assets/feature_releases/${release}/ga?page=${page}&page_size=20&project=jdk&sort_order=ASC&vendor=adoptium
        let data = releases
            .available_releases
            .into_par_iter()
            .flat_map(|release| {
                let mut page = 0;
                let page_size = 1000;
                let mut data = Vec::new();

                loop {
                    let api_url = formatdoc! {"https://api.adoptium.net/v3/assets/feature_releases/{release}/ga
                        ?page={page}
                        &page_size={page_size}
                        &project=jdk
                        &sort_order=ASC
                        &vendor=eclipse",
                        page = page, page_size = page_size, release = release,
                    };
                    debug!("[temurin] fetching release [{release}] page [{page}]");
                    match HTTP.get_json::<Vec<Release>, _>(api_url) {
                        Ok(resp) => {
                            resp.iter().for_each(|release| {
                                let release_data: Vec<JvmData> = map_release(release)
                                    .into_iter()
                                    .filter(|m| !["sbom"].contains(&m.image_type.as_str()))
                                    .collect::<Vec<JvmData>>();
                                data.extend(release_data)
                            });
                            page += 1;
                        }
                        Err(e) => {
                            debug!("[temurin] error fetching page for release [{release}] {e}");
                            break;
                        }
                    }
                }
                data
            })
            .collect::<Vec<JvmData>>();
        jvm_data.extend(data);
        Ok(())
    }
}

fn normalize_features(binary: Binary) -> Option<Vec<String>> {
    let mut features = Vec::new();
    if binary.heap_size == "large" {
        features.push("large_heap".to_string());
    }
    if binary.os == "alpine-linux" || binary.c_lib.as_deref() == Some("musl") {
        features.push("musl".to_string());
    }
    if features.is_empty() { None } else { Some(features) }
}

/// Parses the Adoptium release `timestamp` (RFC 3339, UTC) into the naive UTC
/// datetime stored as `created_at`. Returns `None` when it is missing or
/// malformed, in which case the database falls back to the crawl time.
fn parse_release_timestamp(timestamp: Option<&str>) -> Option<DateTime> {
    let ts = timestamp?.parse::<Timestamp>().ok()?;
    Some(ts.to_zoned_datetime(TimeZone::UTC).datetime())
}

fn map_release(release: &Release) -> Vec<JvmData> {
    let mut jvm_data = Vec::new();
    let created_at = parse_release_timestamp(release.timestamp.as_deref());
    for binary in &release.binaries {
        let package = binary.package.clone();
        let package_checksum = package.as_ref().and_then(|p| p.checksum.clone());
        let package_checksum_link = package.as_ref().and_then(|p| p.checksum_link.clone());
        let package_link = package.as_ref().map(|p| p.link.clone());
        let package_name = package.as_ref().map(|p| p.name.clone());
        let package_extension = package_name.as_ref().map(|p| get_extension(p));

        let java_jvm_data = JvmData {
            architecture: normalize_architecture(binary.architecture.as_str()),
            checksum: package_checksum.and_then(|c| format!("sha256:{c}").into()),
            checksum_url: package_checksum_link,
            created_at,
            image_type: binary.image_type.clone(),
            features: normalize_features(binary.clone()),
            file_type: package_extension.unwrap_or_default().to_string(),
            filename: package_name.unwrap_or_default().to_string(),
            java_version: release.version_data.openjdk_version.clone().to_string(),
            jvm_impl: binary.jvm_impl.clone(),
            os: normalize_os(binary.os.as_str()),
            size: Some(package.as_ref().map(|p| p.size as i32).unwrap_or(0)),
            release_type: release.release_type.clone().to_string(),
            url: package_link.unwrap_or_default().to_string(),
            vendor: "temurin".to_string(),
            version: release_version(&release.version_data.openjdk_version, &release.version_data.semver),
        };
        jvm_data.push(java_jvm_data);
    }
    jvm_data
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct AvailableReleases {
    available_lts_releases: Vec<u8>,
    available_releases: Vec<u8>,
    most_recent_feature_release: u8,
    most_recent_feature_version: u8,
    most_recent_lts: u8,
    tip_version: u8,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Release {
    binaries: Vec<Binary>,
    release_name: String,
    release_type: String,
    /// When upstream published the release (not when we first crawled it).
    #[serde(default)]
    timestamp: Option<String>,
    updated_at: String,
    version_data: VersionData,
    vendor: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct VersionData {
    openjdk_version: String,
    semver: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Binary {
    architecture: String,
    c_lib: Option<String>,
    heap_size: String,
    image_type: String,
    installer: Option<Installer>,
    jvm_impl: String,
    os: String,
    package: Option<Package>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Installer {
    checksum: Option<String>,
    checksum_link: Option<String>,
    link: String,
    name: String,
    size: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Package {
    checksum: Option<String>,
    checksum_link: Option<String>,
    link: String,
    name: String,
    size: u64,
}

/// The version a release is published under.
///
/// Adoptium's `semver` folds a hotfix into the build number (`25.0.4+101`, or
/// `25.0.5+100000002` in the newer encoding), which matches nothing outside Adoptium.
/// A hotfix keeps the canonical Java version instead (`25.0.4.1+1`), the name SDKMAN
/// and `java -version` use. Other releases keep the normalized semver.
fn release_version(openjdk_version: &str, semver: &str) -> String {
    let normalized = normalize_version(semver);
    let Some((core, rest)) = openjdk_version.split_once('+') else {
        return normalized;
    };
    let parts: Vec<&str> = core.split('.').collect();
    let hotfix = parts.len() > 3 && parts[3..].iter().any(|p| *p != "0");
    let build: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let Some((_, semver_build)) = normalized.split_once('+') else {
        return normalized;
    };
    if !hotfix || build.is_empty() {
        return normalized;
    }
    // keep what follows the build number in the semver ("101.0.LTS" -> ".0.LTS")
    let suffix = semver_build.trim_start_matches(|c: char| c.is_ascii_digit());
    format!("{core}+{build}{suffix}")
}

#[cfg(test)]
mod tests {
    use crate::jvm::vendor::temurin::{Binary, normalize_features, parse_release_timestamp, release_version};

    #[test]
    fn test_release_version() {
        // hotfixes use the canonical Java version, in both Adoptium encodings
        assert_eq!(
            release_version("25.0.4.1+1-LTS", "25.0.4+101.0.LTS"),
            "25.0.4.1+1.0.LTS"
        );
        assert_eq!(
            release_version("25.0.5.1+2-LTS", "25.0.5+100000002.0.LTS"),
            "25.0.5.1+2.0.LTS"
        );
        assert_eq!(release_version("17.0.21.1+2", "17.0.21+100000002"), "17.0.21.1+2");
        assert_eq!(release_version("26.0.2.1+1", "26.0.2+101"), "26.0.2.1+1");
        // regular releases and a zero fourth component are unchanged
        assert_eq!(release_version("25.0.4+7-LTS", "25.0.4+7.0.LTS"), "25.0.4+7.0.LTS");
        assert_eq!(release_version("27.0.1.0", "27.0.1+0"), "27.0.1+0");
        assert_eq!(release_version("21", "21.0.0+35"), "21.0.0+35");
    }

    #[test]
    fn test_parse_release_timestamp() {
        let parsed = parse_release_timestamp(Some("2026-11-18T20:39:00Z")).unwrap();
        assert_eq!(parsed.to_string(), "2026-11-18T20:39:00");
        assert_eq!(parse_release_timestamp(None), None);
        assert_eq!(parse_release_timestamp(Some("not a date")), None);
    }

    #[test]
    fn test_normalize_features() {
        for (values, expected) in [
            (
                (None, "large".to_string(), "linux".to_string()),
                Some(vec!["large_heap".to_string()]),
            ),
            ((None, "normal".to_string(), "linux".to_string()), None),
            (
                (None, "normal".to_string(), "alpine-linux".to_string()),
                Some(vec!["musl".to_string()]),
            ),
            (
                (Some("musl".to_string()), "normal".to_string(), "linux".to_string()),
                Some(vec!["musl".to_string()]),
            ),
        ] {
            let binary = Binary {
                architecture: "x64".to_string(),
                c_lib: values.0,
                heap_size: values.1,
                image_type: "jdk".to_string(),
                installer: None,
                jvm_impl: "temurin".to_string(),
                os: values.2,
                package: None,
            };
            let actual = normalize_features(binary.clone());
            assert_eq!(expected, actual);
        }
    }
}
