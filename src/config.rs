//! Settings (SPEC §5): a few command-line options; everything else is fixed.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::PathBuf;

use clap::Parser;
use jiff::tz::TimeZone;

/// Serve the Git repository of the current directory over HTTP.
#[derive(Debug, Parser)]
#[command(name = "repo-viewer", version, about)]
pub struct Args {
    /// Address to listen on
    #[arg(long, value_name = "ADDR", default_value = "0.0.0.0:3000")]
    pub listen: String,
    /// External base URL, used for the feeds and the QR code
    /// [default: http://<LAN address>:<port> when listening on all interfaces,
    /// http://<ADDR> otherwise]
    #[arg(long, value_name = "URL")]
    pub base_url: Option<String>,
    /// Site name shown in the header and the page titles
    #[arg(long, value_name = "NAME", default_value = "repo-viewer")]
    pub name: String,
    /// Time zone for dates (IANA name)
    #[arg(long, value_name = "TZ", default_value = "Asia/Tokyo")]
    pub timezone: String,
    /// Cache directory [default: $XDG_CACHE_HOME/repo-viewer or ~/.cache/repo-viewer]
    #[arg(long, value_name = "DIR")]
    pub cache_dir: Option<PathBuf>,

    // Limits used by the integration tests; not part of the interface.
    #[arg(long, hide = true)]
    pub log_page_size: Option<u64>,
    #[arg(long, hide = true)]
    pub max_diff_files: Option<u64>,
    #[arg(long, hide = true)]
    pub last_commit_sync_budget_ms: Option<u64>,
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ConfigError(String);

#[derive(Debug, Clone)]
pub struct Config {
    pub site: Site,
    pub server: Server,
    pub storage: Storage,
    pub git: Git,
    pub web: Web,
    pub robots: Robots,
    /// Parsed `--timezone`.
    pub tz: TimeZone,
}

#[derive(Debug, Clone)]
pub struct Site {
    pub name: String,
    /// External base URL without a trailing slash.
    pub base_url: String,
}

#[derive(Debug, Clone)]
pub struct Server {
    pub listen: String,
    pub request_timeout_secs: u64,
}

#[derive(Debug, Clone)]
pub struct Storage {
    pub cache_dir: PathBuf,
}

#[derive(Debug, Clone)]
pub struct Git {
    pub binary: String,
    pub timeout_secs: u64,
    pub max_concurrent: u64,
}

#[derive(Debug, Clone)]
pub struct Web {
    pub log_page_size: u64,
    pub max_highlight_bytes: u64,
    pub max_display_bytes: u64,
    pub max_readme_bytes: u64,
    pub max_diff_files: u64,
    pub max_diff_lines: u64,
    pub max_diff_lines_per_file: u64,
    pub last_commit_sync_budget_ms: u64,
    pub last_commit_max_commits: u64,
    pub last_commit_background_timeout_secs: u64,
    pub last_commit_max_background_jobs: u64,
    pub last_commit_cache_max_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct Robots {
    pub disallow_heavy_pages: bool,
}

impl Config {
    /// Build and validate the settings from the command line (SPEC §5).
    pub fn from_args(args: Args) -> Result<Config, ConfigError> {
        let invalid = |m: String| Err(ConfigError(m));

        let listen: SocketAddr = match args.listen.parse() {
            Ok(a) => a,
            Err(_) => {
                return invalid(format!(
                    "--listen must be an IP address and port such as 0.0.0.0:3000, got '{}'",
                    args.listen
                ));
            }
        };
        let base_url = match args.base_url {
            Some(u) => {
                let base = u.trim_end_matches('/').to_string();
                let rest = base
                    .strip_prefix("https://")
                    .or_else(|| base.strip_prefix("http://"));
                match rest {
                    Some(host) if !host.is_empty() && !host.starts_with('/') => base,
                    _ => {
                        return invalid(format!(
                            "--base-url must be an absolute http:// or https:// URL, got '{u}'"
                        ));
                    }
                }
            }
            None => default_base_url(listen),
        };
        let tz = match TimeZone::get(&args.timezone) {
            Ok(tz) => tz,
            Err(e) => {
                return invalid(format!(
                    "--timezone '{}' is not a valid IANA time zone: {e}",
                    args.timezone
                ));
            }
        };
        let cache_dir = match args.cache_dir.or_else(default_cache_dir) {
            Some(d) => std::path::absolute(&d).unwrap_or(d),
            None => {
                return invalid(
                    "--cache-dir is not given and neither $XDG_CACHE_HOME nor $HOME is set".into(),
                );
            }
        };
        for (flag, value) in [
            ("--log-page-size", args.log_page_size),
            ("--max-diff-files", args.max_diff_files),
        ] {
            if value == Some(0) {
                return invalid(format!("{flag} must be a positive number"));
            }
        }

        let mut web = Web::default();
        web.log_page_size = args.log_page_size.unwrap_or(web.log_page_size);
        web.max_diff_files = args.max_diff_files.unwrap_or(web.max_diff_files);
        // 0 means: always compute in the background (SPEC §8.6.1).
        web.last_commit_sync_budget_ms = args
            .last_commit_sync_budget_ms
            .unwrap_or(web.last_commit_sync_budget_ms);

        Ok(Config {
            site: Site {
                name: args.name,
                base_url,
            },
            server: Server {
                listen: listen.to_string(),
                request_timeout_secs: 30,
            },
            storage: Storage { cache_dir },
            git: Git {
                binary: "git".into(),
                timeout_secs: 600,
                max_concurrent: 8,
            },
            web,
            robots: Robots {
                disallow_heavy_pages: true,
            },
            tz,
        })
    }

    /// URL of the site root, printed at start.
    pub fn site_url(&self) -> String {
        format!("{}/", self.site.base_url)
    }
}

impl Default for Web {
    fn default() -> Self {
        Web {
            log_page_size: 50,
            max_highlight_bytes: 512 * 1024,
            max_display_bytes: 2 * 1024 * 1024,
            max_readme_bytes: 1024 * 1024,
            max_diff_files: 300,
            max_diff_lines: 20000,
            max_diff_lines_per_file: 5000,
            last_commit_sync_budget_ms: 1500,
            last_commit_max_commits: 50000,
            last_commit_background_timeout_secs: 60,
            last_commit_max_background_jobs: 2,
            last_commit_cache_max_bytes: 256 * 1024 * 1024,
        }
    }
}

/// `http://<listen>`; for an unspecified address (all interfaces), the LAN
/// address of this machine so that other devices (a phone) can open the URL.
fn default_base_url(listen: SocketAddr) -> String {
    let ip = if listen.ip().is_unspecified() {
        lan_address().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST))
    } else {
        listen.ip()
    };
    format!("http://{}", SocketAddr::new(ip, listen.port()))
}

/// The local address the system would use to reach other hosts. Connecting a
/// UDP socket only selects a route; no packet is sent.
fn lan_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
}

/// `$XDG_CACHE_HOME/repo-viewer`, or `$HOME/.cache/repo-viewer`.
fn default_cache_dir() -> Option<PathBuf> {
    let nonempty = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(x) = nonempty("XDG_CACHE_HOME").filter(|p| p.is_absolute()) {
        return Some(x.join("repo-viewer"));
    }
    nonempty("HOME").map(|h| h.join(".cache").join("repo-viewer"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(args: &[&str]) -> Result<Config, ConfigError> {
        let mut argv = vec!["repo-viewer", "--cache-dir", "/tmp/x"];
        argv.extend_from_slice(args);
        Config::from_args(Args::try_parse_from(argv).unwrap())
    }

    #[test]
    fn defaults_and_normalization() {
        let c = config(&["--listen", "127.0.0.1:3000"]).unwrap();
        assert_eq!(c.site.base_url, "http://127.0.0.1:3000");
        assert_eq!(c.site_url(), "http://127.0.0.1:3000/");
        assert_eq!(c.tz.iana_name(), Some("Asia/Tokyo"));
        assert_eq!(c.web.log_page_size, 50);
        let c = config(&[
            "--base-url",
            "https://git.example.com/",
            "--timezone",
            "UTC",
        ])
        .unwrap();
        assert_eq!(c.site.base_url, "https://git.example.com");
        // All interfaces: a reachable address, never 0.0.0.0.
        let c = config(&[]).unwrap();
        assert!(c.site.base_url.starts_with("http://"));
        assert!(c.site.base_url.ends_with(":3000"));
        assert!(!c.site.base_url.contains("0.0.0.0"));
    }

    #[test]
    fn invalid_values_are_rejected() {
        for args in [
            &["--base-url", "ftp://x"][..],
            &["--timezone", "Nowhere/City"],
            &["--listen", "localhost"],
            &["--log-page-size", "0"],
        ] {
            assert!(config(args).is_err(), "{args:?}");
        }
    }
}
