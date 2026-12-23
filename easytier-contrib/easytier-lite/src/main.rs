//! A minimal EasyTier node for relay / subnet-gateway duty.
//!
//! Everything is configured on the command line or through an optional plain
//! TOML config file; there is no config server and no clap. Command-line flags
//! override the matching fields from the file, and parts of the file that this
//! build does not compile (wireguard, quic, socks5, ...) are ignored by the
//! compact runtime instead of being rejected.
//!
//! The network runs with a policy that suits a small router acting as a
//! relay or a subnet gateway:
//!
//! * the virtual NIC behaves like official `easytier-core`: it is created by
//!   default and `--no-tun` disables it.
//! * routing / role switches use the official `easytier-core` flag names and
//!   defaults: `--latency-first`, `--enable-exit-node`, `--exit-nodes`,
//!   `--relay-all-peer-rpc`, `--enable-kcp-proxy`, `--private-mode` — all off
//!   unless passed. Nothing is hard-pinned.
//! * `use_smoltcp` is a build capability here (the compact runtime has no
//!   kernel-forwarding gateway), not a policy switch, so it is not exposed.
//! * `--private-group` (lite extension) — admit specific networks while
//!   private mode is on.

use std::{ffi::OsString, net::IpAddr, str::FromStr as _, sync::Arc};

use anyhow::Context as _;
use cidr::{Ipv4Cidr, Ipv4Inet};
use easytier::{
    common::{
        config::{
            ConfigFileControl, ConfigLoader as _, NetworkIdentity, PeerConfig, TomlConfigLoader,
        },
        log,
    },
    instance::factory::native_compact_instance_manager_with_runtime,
    proto::common::FlagsPatch,
    rpc_service::ReadOnlyApiRpcServer,
};
use easytier_core::config::PrivateGroupConfig;

/// Where the read-only management API listens. Fixed, loopback only: this is
/// what `easytier-cli` and the LuCI app talk to.
const RPC_PORTAL: &str = "127.0.0.1:15888";

const USAGE: &str = "\
easytier-lite — minimal EasyTier relay / subnet-gateway node

Usage:
  easytier-lite --network-name <NAME> [OPTIONS]
  easytier-lite --config-file <PATH>[,...] [OPTIONS]

Required (unless supplied by --config-file):
  --network-name <NAME>        network name this node joins

Config:
  -c, --config-file <PATH>     official easytier-core TOML config file;
                               repeatable, comma-separated, or several paths
                               after one -c (same as easytier-core); each file
                               runs as its own network instance concurrently;
                               with one file, command-line options override
                               same-name fields; with several files they apply
                               only to the file whose network_name matches
                               --network-name; features not compiled into lite
                               are ignored

Options:
  --network-secret <SECRET>    network secret; omit for a secret-less network
  --hostname <NAME>            name shown to other nodes; defaults to the
                               system hostname (32 chars max)
  --ipv4 <CIDR>                static virtual address, e.g. 10.126.126.1/24
  -d, --dhcp                   let the network assign a virtual address instead
      --no-tun                  do not create the virtual NIC (relay / subnet
                               proxy only, no kernel routes are installed)
      --enable-kcp-proxy        KCP-proxy this node's outbound TCP streams
                               (helps on lossy UDP paths; off by default)
      --enable-exit-node        allow this node to act as an exit node
                               (default off, same as official easytier-core)
      --exit-nodes <IP,...>     route this node's traffic through the given
                               exit node(s), virtual IPv4/IPv6 addresses;
                               priority follows list order (--exit-nodes)
      --relay-all-peer-rpc      relay RPC packets for peers outside the relay
                               whitelist (default off, hub duty)
      --latency-first           prefer the lowest-latency path over the
                               shortest path (default off)
      --private-mode            only admit networks listed by --private-group
                               (or sharing this node's secret)
  -p, --peers <URL,...>        peers to connect to, e.g. tcp://1.2.3.4:11010
  -l, --listeners <URL,...>    listeners, e.g. tcp://0.0.0.0:11010
                               defaults to tcp+udp on 0.0.0.0:11010
      --no-listener            only connect out, never accept connections
  -n, --proxy-networks <CIDR,...>
                               local subnets to export, e.g. 192.168.1.0/24
                               also accepts 192.168.1.0/24->10.10.0.0/24
      --private-group <NAME#SECRET>
                               admit this network while private mode is on;
                               repeatable, NAME# admits by name only
      --console-log-level <LEVEL>
                               trace|debug|info|warn|error|off (default: info)
  -h, --help                   show this help
  -V, --version                show the version

Private mode is off by default (same as official easytier-core); the OpenWrt
init script keeps it on for existing deployments. A node whose network name
and secret are not listed by --private-group (and differ from this node's) is
rejected while it is on.

With several --config-file files, each file should define its own listeners,
virtual IPv4/DHCP address, hostname and peers; the default tcp/udp 11010
listener is only filled in for single-network runs.
";

enum Command {
    Run(Options),
    Exit,
}

#[derive(Default)]
struct Options {
    config_files: Vec<String>,
    network_name: Option<String>,
    network_secret: Option<String>,
    hostname: Option<String>,
    ipv4: Option<String>,
    dhcp: bool,
    peers: Vec<String>,
    listeners: Vec<String>,
    no_listener: bool,
    no_tun: bool,
    kcp_proxy: bool,
    enable_exit_node: bool,
    relay_all_peer_rpc: bool,
    latency_first: bool,
    private_mode: bool,
    exit_nodes: Vec<String>,
    proxy_networks: Vec<String>,
    private_groups: Vec<String>,
    console_log_level: Option<String>,
}

fn take_value(
    flag: &str,
    inline: Option<String>,
    args: &mut impl Iterator<Item = OsString>,
) -> anyhow::Result<String> {
    if let Some(value) = inline {
        return Ok(value);
    }
    args.next()
        .with_context(|| format!("{flag} requires a value"))?
        .into_string()
        .map_err(|_| anyhow::anyhow!("{flag} must be valid UTF-8"))
}

/// Appends one or more comma separated entries.
fn push_list(target: &mut Vec<String>, raw: String) {
    for part in raw.split(',') {
        let part = part.trim();
        if !part.is_empty() {
            target.push(part.to_owned());
        }
    }
}

fn parse_args(args: impl Iterator<Item = OsString>) -> anyhow::Result<Command> {
    let mut args = args.peekable();
    let mut options = Options::default();

    while let Some(arg) = args.next() {
        let arg = arg
            .into_string()
            .map_err(|_| anyhow::anyhow!("arguments must be valid UTF-8"))?;
        if arg == "-h" || arg == "--help" {
            print!("{USAGE}");
            return Ok(Command::Exit);
        }
        if arg == "-V" || arg == "--version" {
            println!("easytier-lite {}", env!("CARGO_PKG_VERSION"));
            return Ok(Command::Exit);
        }

        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) => (flag.to_owned(), Some(value.to_owned())),
            None => (arg, None),
        };

        match flag.as_str() {
            "-c" | "--config-file" => {
                push_list(
                    &mut options.config_files,
                    take_value(&flag, inline, &mut args)?,
                );
                // 与官方 `num_args = 1..` 一致：`-c a.toml b.toml` 也支持。
                loop {
                    let is_option = match args.peek() {
                        Some(next) => next
                            .to_str()
                            .context("arguments must be valid UTF-8")?
                            .starts_with('-'),
                        None => break,
                    };
                    if is_option {
                        break;
                    }
                    let value = args
                        .next()
                        .expect("peeked argument")
                        .into_string()
                        .map_err(|_| anyhow::anyhow!("arguments must be valid UTF-8"))?;
                    push_list(&mut options.config_files, value);
                }
            }
            "--network-name" => {
                options.network_name = Some(take_value(&flag, inline, &mut args)?)
            }
            "--network-secret" => {
                options.network_secret = Some(take_value(&flag, inline, &mut args)?)
            }
            "--hostname" => options.hostname = Some(take_value(&flag, inline, &mut args)?),
            "--ipv4" => options.ipv4 = Some(take_value(&flag, inline, &mut args)?),
            "-d" | "--dhcp" => options.dhcp = true,
            "-p" | "--peers" => push_list(&mut options.peers, take_value(&flag, inline, &mut args)?),
            "-l" | "--listeners" => {
                push_list(&mut options.listeners, take_value(&flag, inline, &mut args)?)
            }
            "--no-listener" => options.no_listener = true,
            "--no-tun" => options.no_tun = true,
            "--enable-kcp-proxy" | "--kcp-proxy" => options.kcp_proxy = true,
            "--enable-exit-node" => options.enable_exit_node = true,
            "--relay-all-peer-rpc" => options.relay_all_peer_rpc = true,
            "--latency-first" => options.latency_first = true,
            "--private-mode" => options.private_mode = true,
            "--exit-nodes" | "--exit-node" => push_list(
                &mut options.exit_nodes,
                take_value(&flag, inline, &mut args)?,
            ),
            "-n" | "--proxy-networks" => push_list(
                &mut options.proxy_networks,
                take_value(&flag, inline, &mut args)?,
            ),
            "--private-group" => push_list(
                &mut options.private_groups,
                take_value(&flag, inline, &mut args)?,
            ),
            "--console-log-level" => {
                options.console_log_level = Some(take_value(&flag, inline, &mut args)?)
            }
            other => anyhow::bail!("unknown argument {other:?}; try --help"),
        }
    }

    if options.network_name.is_none() && options.config_files.is_empty() {
        anyhow::bail!("--network-name or --config-file is required; try --help");
    }
    Ok(Command::Run(options))
}

fn parse_peer(raw: &str) -> anyhow::Result<PeerConfig> {
    Ok(PeerConfig {
        uri: url::Url::parse(raw).with_context(|| format!("invalid peer {raw:?}"))?,
        peer_public_key: None,
    })
}

fn parse_proxy_network(raw: &str) -> anyhow::Result<(Ipv4Cidr, Option<Ipv4Cidr>)> {
    let (real, mapped) = match raw.split_once("->") {
        Some((real, mapped)) => (real.trim(), Some(mapped.trim())),
        None => (raw.trim(), None),
    };
    let real =
        Ipv4Cidr::from_str(real).with_context(|| format!("invalid proxy network {real:?}"))?;
    let mapped = match mapped {
        Some(mapped) => Some(
            Ipv4Cidr::from_str(mapped)
                .with_context(|| format!("invalid mapped network {mapped:?}"))?,
        ),
        None => None,
    };
    Ok((real, mapped))
}

/// Parses `NAME#SECRET`; `NAME#` admits by name only, bare `NAME` does the same.
fn parse_private_group(raw: &str) -> PrivateGroupConfig {
    let (name, secret) = match raw.split_once('#') {
        Some((name, secret)) if !secret.is_empty() => (name, Some(secret.to_owned())),
        Some((name, _)) => (name, None),
        None => (raw, None),
    };
    PrivateGroupConfig {
        network_name: name.to_owned(),
        network_secret: secret,
    }
}

fn load_config_file(path: &str) -> anyhow::Result<TomlConfigLoader> {
    let contents = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read config file {path:?}"))?;
    TomlConfigLoader::new_from_str_with_source(path, &contents)
        .with_context(|| format!("failed to parse config file {path:?}"))
}

/// 作用于单份配置的网络级字段：network identity、hostname、地址、peer、监听、
/// 导出网段、出口节点。
fn apply_network_overrides(
    config: &TomlConfigLoader,
    options: &Options,
    default_listeners: bool,
) -> anyhow::Result<()> {
    // 配置文件的 network_identity 作为底子，命令行显式传入的 name/secret 覆盖对应字段。
    let parsed_identity = config.get_network_identity();
    if parsed_identity.network_name.is_empty() {
        let network_name = options
            .network_name
            .clone()
            .context("--network-name is required when the config file has no network_identity.network_name")?;
        config.set_network_identity(NetworkIdentity::new(
            network_name,
            options.network_secret.clone().unwrap_or_default(),
        ));
    } else if options.network_name.is_some() || options.network_secret.is_some() {
        let mut identity = parsed_identity;
        if let Some(name) = options.network_name.as_deref() {
            identity.network_name = name.to_owned();
        }
        if let Some(secret) = options.network_secret.as_deref() {
            identity.network_secret = Some(secret.to_owned());
        }
        identity.network_secret_digest = None;
        config.set_network_identity(identity);
    }

    // Same contract as `easytier-core --hostname`: the value goes in verbatim and
    // the core normalises it on read (strips control chars, keeps 32 chars, and
    // falls back to the system hostname when nothing usable is left).
    if let Some(hostname) = options.hostname.as_deref() {
        config.set_hostname(Some(hostname.to_owned()));
    }

    if let Some(ipv4) = options.ipv4.as_deref() {
        let ipv4 =
            Ipv4Inet::from_str(ipv4).with_context(|| format!("invalid --ipv4 {ipv4:?}"))?;
        config.set_ipv4(Some(ipv4));
        config.set_dhcp(false);
    } else if options.dhcp {
        config.set_dhcp(true);
        config.set_ipv4(None);
    }

    // 列表类参数：命令行给出时整组覆盖文件，否则保留配置文件里的值。
    if !options.peers.is_empty() {
        let peers = options
            .peers
            .iter()
            .map(|peer| parse_peer(peer))
            .collect::<anyhow::Result<Vec<_>>>()?;
        config.set_peers(peers);
    }

    if options.no_listener {
        config.set_listeners(Vec::new());
    } else if !options.listeners.is_empty() {
        let listeners = options
            .listeners
            .iter()
            .map(|listener| {
                url::Url::parse(listener)
                    .with_context(|| format!("invalid listener {listener:?}"))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        config.set_listeners(listeners);
    } else if default_listeners && config.get_listeners().is_none() {
        config.set_listeners(vec![
            url::Url::parse("tcp://0.0.0.0:11010").expect("static url"),
            url::Url::parse("udp://0.0.0.0:11010").expect("static url"),
        ]);
    }

    if !options.proxy_networks.is_empty() {
        config.clear_proxy_cidrs();
        for raw in &options.proxy_networks {
            let (real, mapped) = parse_proxy_network(raw)?;
            config.add_proxy_cidr(real, mapped)?;
        }
    }

    // 客户端出口节点：把自己流量交给别的节点出网（lite 不做出口，只用出口）。
    if !options.exit_nodes.is_empty() {
        let nodes = options
            .exit_nodes
            .iter()
            .map(|raw| {
                IpAddr::from_str(raw).with_context(|| format!("invalid --exit-nodes {raw:?}"))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        config.set_exit_nodes(nodes);
    }

    Ok(())
}

/// 作用于所有实例的节点级策略：角色/路由开关与私组白名单。
fn apply_global_overrides(config: &TomlConfigLoader, options: &Options) {
    if !options.private_groups.is_empty() {
        config.set_private_groups(
            options
                .private_groups
                .iter()
                .map(|raw| parse_private_group(raw))
                .collect(),
        );
    }
    // 角色/路由开关全部对齐官方 easytier-core 参数名与默认值（false），不写死。
    // 命令行只覆盖显式给出的开关，配置文件里单独打开的开关保留。
    config.patch_flags(FlagsPatch {
        latency_first: options.latency_first.then_some(true),
        enable_exit_node: options.enable_exit_node.then_some(true),
        relay_all_peer_rpc: options.relay_all_peer_rpc.then_some(true),
        private_mode: options.private_mode.then_some(true),
        ..Default::default()
    });
    // 与官方 easytier-core 一致：默认开 TUN，显式传 --no-tun 才关闭。
    if options.no_tun {
        config.patch_flags(FlagsPatch {
            no_tun: Some(true),
            ..Default::default()
        });
    }
    // KCP 代理按需开启：丢包链路优化，默认关。
    if options.kcp_proxy {
        config.patch_flags(FlagsPatch {
            enable_kcp_proxy: Some(true),
            ..Default::default()
        });
    }
}

/// 多份配置时，哪些命令行选项属于“必须指定 --network-name 才能落到某一实例”的。
fn has_network_scoped_options(options: &Options) -> bool {
    options.network_secret.is_some()
        || options.hostname.is_some()
        || options.ipv4.is_some()
        || options.dhcp
        || !options.peers.is_empty()
        || !options.listeners.is_empty()
        || options.no_listener
        || !options.proxy_networks.is_empty()
        || !options.exit_nodes.is_empty()
}

fn build_configs(options: &Options) -> anyhow::Result<Vec<TomlConfigLoader>> {
    if options.config_files.is_empty() {
        let config = TomlConfigLoader::default();
        apply_network_overrides(&config, options, true)?;
        apply_global_overrides(&config, options);
        return Ok(vec![config]);
    }

    let multiple = options.config_files.len() > 1;
    let mut loaded = Vec::with_capacity(options.config_files.len());
    for path in &options.config_files {
        loaded.push((path.clone(), load_config_file(path)?));
    }

    if multiple {
        if let Some(name) = options.network_name.as_deref() {
            let matches = loaded
                .iter()
                .any(|(_, config)| config.get_network_identity().network_name == name);
            anyhow::ensure!(
                matches,
                "--network-name {name:?} does not match any of the given --config-file files"
            );
        } else if has_network_scoped_options(options) {
            anyhow::bail!(
                "--network-name is required to select which config file the command-line network options apply to when several --config-file files are given"
            );
        }
    }

    let mut configs = Vec::with_capacity(loaded.len());
    for (path, config) in loaded {
        let matched = multiple
            && options
                .network_name
                .as_deref()
                .is_some_and(|name| config.get_network_identity().network_name == name);
        if !multiple || matched {
            apply_network_overrides(&config, options, !multiple)?;
        }
        apply_global_overrides(&config, options);

        if config.get_network_identity().network_name.is_empty() {
            if multiple {
                anyhow::bail!("config file {path:?} has no network_identity.network_name");
            }
            anyhow::bail!(
                "--network-name is required when the config file has no network_identity.network_name"
            );
        }
        configs.push(config);
    }
    Ok(configs)
}

/// 单网络构建（测试与单配置路径使用）。
#[cfg(test)]
fn build_config(options: &Options) -> anyhow::Result<TomlConfigLoader> {
    let mut configs = build_configs(options)?;
    anyhow::ensure!(configs.len() == 1, "expected exactly one config");
    Ok(configs.remove(0))
}

#[tokio::main(worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    let Command::Run(options) = parse_args(std::env::args_os().skip(1))? else {
        return Ok(());
    };

    log::init_console_with_level(options.console_log_level.as_deref().unwrap_or("info"))?;

    let configs = build_configs(&options)?;
    let manager = Arc::new(native_compact_instance_manager_with_runtime(
        tokio::runtime::Handle::current(),
    ));
    let mut instance_ids = Vec::with_capacity(configs.len());
    for config in configs {
        instance_ids.push(manager.run_network_instance(config, ConfigFileControl::STATIC_CONFIG)?);
    }
    let _rpc_server =
        ReadOnlyApiRpcServer::new(Some(RPC_PORTAL.to_owned()), None, manager.clone())?
            .serve()
            .await?;

    eprintln!(
        "easytier-lite started: instances={instance_ids:?}, proxies={:?}, rpc={RPC_PORTAL}",
        options.proxy_networks
    );

    let stopped_unexpectedly = tokio::select! {
        signal = tokio::signal::ctrl_c() => {
            signal.context("failed to listen for Ctrl-C")?;
            false
        }
        _ = manager.wait() => true,
    };

    for instance in manager.instances() {
        instance.stop().await;
    }
    if stopped_unexpectedly {
        anyhow::bail!("EasyTier instance stopped unexpectedly");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse<I, S>(args: I) -> anyhow::Result<Options>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let args = args
            .into_iter()
            .map(|arg| OsString::from(arg.as_ref()))
            .collect::<Vec<_>>()
            .into_iter();
        match parse_args(args)? {
            Command::Run(options) => Ok(options),
            Command::Exit => panic!("expected a run command"),
        }
    }

    fn write_temp_config(tag: &str, body: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "easytier-lite-{}-{tag}.toml",
            std::process::id()
        ));
        std::fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn parses_the_full_command_line() {
        let options = parse([
            "--network-name",
            "home",
            "--network-secret=s3cret",
            "--hostname",
            "k2p",
            "--ipv4",
            "10.126.126.1/24",
            "-p",
            "tcp://1.2.3.4:11010",
            "-l",
            "udp://0.0.0.0:11010,tcp://0.0.0.0:11010",
            "-n",
            "192.168.1.0/24",
            "--private-group",
            "office#officepass",
            "--console-log-level",
            "debug",
        ])
        .unwrap();

        assert_eq!(options.network_name.as_deref(), Some("home"));
        assert_eq!(options.network_secret.as_deref(), Some("s3cret"));
        assert_eq!(options.hostname.as_deref(), Some("k2p"));
        assert_eq!(options.ipv4.as_deref(), Some("10.126.126.1/24"));
        assert_eq!(options.peers, ["tcp://1.2.3.4:11010"]);
        assert_eq!(options.listeners.len(), 2);
        assert_eq!(options.proxy_networks, ["192.168.1.0/24"]);
        assert_eq!(options.private_groups, ["office#officepass"]);
        assert_eq!(options.console_log_level.as_deref(), Some("debug"));
    }

    #[test]
    fn requires_a_network_name() {
        assert!(parse(["--dhcp"]).is_err());
    }

    #[test]
    fn rejects_unknown_arguments() {
        assert!(parse(["--network-name", "home", "--bogus-flag", "x.toml"]).is_err());
    }

    #[test]
    fn config_file_supplies_official_toml_fields() {
        let path = write_temp_config(
            "fields",
            r#"
hostname = "router"
ipv4 = "10.126.126.9/24"
# wg 未编译进 lite：配置解析接受，compact 运行时随后忽略该监听协议。
listeners = ["tcp://0.0.0.0:11010", "wg://0.0.0.0:11011"]
exit_nodes = ["10.126.126.1"]

[network_identity]
network_name = "home"
network_secret = "s3cret"

[[peer]]
uri = "tcp://1.2.3.4:11010"

[[proxy_network]]
cidr = "192.168.1.0/24"

[[private_group]]
network_name = "office"
network_secret = "officepass"

[flags]
latency_first = true
private_mode = true
no_tun = true
enable_kcp_proxy = true

[vpn_portal_config]
enabled = true
wireguard_listen = "0.0.0.0:11011"
"#,
        );

        let path_str = path.to_string_lossy().into_owned();
        let options = parse(["--config-file", path_str.as_str()]).unwrap();
        let config = build_config(&options).unwrap();

        assert_eq!(config.get_network_identity().network_name, "home");
        assert_eq!(
            config.get_network_identity().network_secret.as_deref(),
            Some("s3cret")
        );
        assert_eq!(config.get_hostname(), "router");
        assert_eq!(config.get_ipv4().unwrap().to_string(), "10.126.126.9/24");
        assert_eq!(config.get_peers().len(), 1);
        assert_eq!(config.get_peers()[0].uri.as_str(), "tcp://1.2.3.4:11010");
        assert_eq!(config.get_listeners().unwrap().len(), 2);
        assert_eq!(config.get_proxy_cidrs().len(), 1);
        assert_eq!(
            config.get_proxy_cidrs()[0].cidr.to_string(),
            "192.168.1.0/24"
        );
        assert_eq!(config.get_private_groups().len(), 1);
        assert_eq!(config.get_private_groups()[0].network_name, "office");
        assert_eq!(
            config.get_exit_nodes(),
            vec![IpAddr::from_str("10.126.126.1").unwrap()]
        );
        let flags = config.get_flags();
        assert_eq!(flags.latency_first, Some(true));
        assert_eq!(flags.private_mode, Some(true));
        assert_eq!(flags.no_tun, Some(true));
        assert_eq!(flags.enable_kcp_proxy, Some(true));

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn command_line_overrides_config_file_and_keeps_file_only_fields() {
        let path = write_temp_config(
            "override",
            r#"
hostname = "file-host"
ipv4 = "10.126.126.9/24"
listeners = ["tcp://0.0.0.0:11010"]
exit_nodes = ["10.126.126.1"]

[network_identity]
network_name = "file-net"
network_secret = "file-secret"

[[peer]]
uri = "tcp://1.2.3.4:11010"

[[proxy_network]]
cidr = "192.168.1.0/24"

[[private_group]]
network_name = "file-group"

[flags]
latency_first = false
enable_exit_node = false
private_mode = true
"#,
        );
        let path_str = path.to_string_lossy().into_owned();

        let options = parse([
            "--config-file",
            path_str.as_str(),
            "--network-name",
            "cli-net",
            "--network-secret",
            "cli-secret",
            "--hostname",
            "cli-host",
            "--ipv4",
            "10.126.126.10/24",
            "--peers",
            "tcp://5.6.7.8:11010",
            "--listeners",
            "udp://0.0.0.0:12000",
            "--proxy-networks",
            "192.168.5.0/24",
            "--private-group",
            "cli-group#cli-pass",
            "--exit-nodes",
            "10.126.126.2",
            "--latency-first",
            "--enable-exit-node",
            "--enable-kcp-proxy",
        ])
        .unwrap();
        let config = build_config(&options).unwrap();

        assert_eq!(config.get_network_identity().network_name, "cli-net");
        assert_eq!(
            config.get_network_identity().network_secret.as_deref(),
            Some("cli-secret")
        );
        assert_eq!(config.get_hostname(), "cli-host");
        assert_eq!(config.get_ipv4().unwrap().to_string(), "10.126.126.10/24");
        assert_eq!(config.get_peers().len(), 1);
        assert_eq!(config.get_peers()[0].uri.as_str(), "tcp://5.6.7.8:11010");
        assert_eq!(
            config
                .get_listeners()
                .unwrap()
                .iter()
                .map(|url| url.as_str().to_owned())
                .collect::<Vec<_>>(),
            ["udp://0.0.0.0:12000"]
        );
        assert_eq!(
            config
                .get_proxy_cidrs()
                .iter()
                .map(|network| network.cidr.to_string())
                .collect::<Vec<_>>(),
            ["192.168.5.0/24"]
        );
        assert_eq!(config.get_private_groups().len(), 1);
        assert_eq!(config.get_private_groups()[0].network_name, "cli-group");
        assert_eq!(
            config.get_exit_nodes(),
            vec![IpAddr::from_str("10.126.126.2").unwrap()]
        );
        let flags = config.get_flags();
        assert_eq!(flags.latency_first, Some(true));
        assert_eq!(flags.enable_exit_node, Some(true));
        assert_eq!(flags.enable_kcp_proxy, Some(true));
        // 命令行没提的开关，保留配置文件里的值。
        assert_eq!(flags.private_mode, Some(true));

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn config_file_without_network_name_is_rejected() {
        let path = write_temp_config("no-name", "hostname = \"router\"\n");
        let path_str = path.to_string_lossy().into_owned();
        let options = parse(["--config-file", path_str.as_str()]).unwrap();
        assert!(build_config(&options).is_err());

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn hostname_is_normalised_by_the_core() {
        // The lite CLI passes the value through untouched; the core trims it to
        // 32 chars and drops control characters, exactly like upstream core does.
        let options = parse(["--network-name", "home", "--hostname", "a\tb"]).unwrap();
        let config = build_config(&options).unwrap();
        assert_eq!(config.get_hostname(), "ab");

        let long = "x".repeat(40);
        let options = parse(["--network-name", "home", "--hostname", long.as_str()]).unwrap();
        let config = build_config(&options).unwrap();
        assert_eq!(config.get_hostname().len(), 32);
    }

    #[test]
    fn hostname_reaches_the_config() {
        let options = parse(["--network-name", "home", "--hostname", "k2p"]).unwrap();
        let config = build_config(&options).unwrap();
        assert_eq!(config.get_hostname(), "k2p");
    }

    #[test]
    fn missing_hostname_falls_back_to_the_system_one() {
        let options = parse(["--network-name", "home"]).unwrap();
        let config = build_config(&options).unwrap();
        assert!(config.get_hostname().is_empty());
    }

    #[test]
    fn parses_mapped_proxy_networks() {
        let (real, mapped) = parse_proxy_network("192.168.1.0/24->10.10.0.0/24").unwrap();

        assert_eq!(real.to_string(), "192.168.1.0/24");
        assert_eq!(mapped.unwrap().to_string(), "10.10.0.0/24");
    }

    #[test]
    fn parses_private_group_entries() {
        let pair = parse_private_group("office#pass");
        assert_eq!(pair.network_name, "office");
        assert_eq!(pair.network_secret.as_deref(), Some("pass"));

        let name_only = parse_private_group("office#");
        assert_eq!(name_only.network_name, "office");
        assert!(name_only.network_secret.is_none());
    }

    #[test]
    fn role_flags_follow_official_names_and_defaults() {
        // 默认全关，与官方 easytier-core 一致；不写死。
        let config = build_config(&parse(["--network-name", "home"]).unwrap()).unwrap();
        let flags = config.get_flags();
        assert_eq!(flags.latency_first, Some(false));
        assert_eq!(flags.enable_exit_node, Some(false));
        assert_eq!(flags.relay_all_peer_rpc, Some(false));
        assert_eq!(flags.private_mode, Some(false));
        assert_eq!(flags.enable_kcp_proxy, Some(false));
        // 这些交回 core 默认值：TUN 默认开、代理走用户态自动 NAT。
        assert_eq!(flags.no_tun, Some(false));
        assert_eq!(flags.proxy_forward_by_system, Some(false));

        // 官方同名开关逐个生效。
        let config = build_config(
            &parse([
                "--network-name",
                "home",
                "--latency-first",
                "--enable-exit-node",
                "--relay-all-peer-rpc",
                "--private-mode",
            ])
            .unwrap(),
        )
        .unwrap();
        let flags = config.get_flags();
        assert_eq!(flags.latency_first, Some(true));
        assert_eq!(flags.enable_exit_node, Some(true));
        assert_eq!(flags.relay_all_peer_rpc, Some(true));
        assert_eq!(flags.private_mode, Some(true));
    }

    #[test]
    fn kcp_proxy_is_off_by_default_and_opted_in_by_flag() {
        let config = build_config(&parse(["--network-name", "home"]).unwrap()).unwrap();
        assert_eq!(config.get_flags().enable_kcp_proxy, Some(false));

        let config = build_config(
            &parse(["--network-name", "home", "--enable-kcp-proxy"]).unwrap(),
        )
        .unwrap();
        assert_eq!(config.get_flags().enable_kcp_proxy, Some(true));
    }

    #[test]
    fn exit_node_reaches_the_config_and_rejects_bad_values() {
        let config = build_config(&parse(["--network-name", "home"]).unwrap()).unwrap();
        assert!(config.get_exit_nodes().is_empty());

        let config = build_config(
            &parse([
                "--network-name",
                "home",
                "--exit-nodes",
                "10.126.126.1,fd11::1",
            ])
            .unwrap(),
        )
        .unwrap();
        let nodes: Vec<String> = config
            .get_exit_nodes()
            .iter()
            .map(|ip| ip.to_string())
            .collect();
        assert_eq!(nodes, ["10.126.126.1", "fd11::1"]);

        let options = parse(["--network-name", "home", "--exit-nodes", "not-an-ip"]).unwrap();
        assert!(build_config(&options).is_err());
    }

    #[test]
    fn tun_is_on_by_default_and_no_tun_flag_disables_it() {
        let config = build_config(&parse(["--network-name", "home"]).unwrap()).unwrap();
        assert_eq!(config.get_flags().no_tun, Some(false));

        let config = build_config(&parse(["--network-name", "home", "--no-tun"]).unwrap()).unwrap();
        assert_eq!(config.get_flags().no_tun, Some(true));
    }

    #[test]
    fn config_file_flag_accepts_multiple_paths_and_repeated_flags() {
        let repeated = parse(["-c", "a.toml", "-c", "b.toml"]).unwrap();
        assert_eq!(repeated.config_files, ["a.toml", "b.toml"]);

        let spaced = parse(["-c", "a.toml", "b.toml"]).unwrap();
        assert_eq!(spaced.config_files, ["a.toml", "b.toml"]);

        let comma = parse(["--config-file=a.toml,b.toml"]).unwrap();
        assert_eq!(comma.config_files, ["a.toml", "b.toml"]);

        let with_flag = parse(["-c", "a.toml", "b.toml", "--no-tun"]).unwrap();
        assert_eq!(with_flag.config_files, ["a.toml", "b.toml"]);
        assert!(with_flag.no_tun);
    }

    const MULTI_HOME: &str = r#"
hostname = "file-home"
ipv4 = "10.126.126.1/24"
listeners = ["tcp://0.0.0.0:11010"]

[network_identity]
network_name = "home"
network_secret = "home-secret"
"#;

    const MULTI_OFFICE: &str = r#"
hostname = "file-office"
ipv4 = "10.126.127.1/24"
listeners = ["tcp://0.0.0.0:11011"]

[network_identity]
network_name = "office"
network_secret = "office-secret"
"#;

    #[test]
    fn multiple_config_files_build_one_instance_each() {
        let a = write_temp_config("multi-a", MULTI_HOME);
        let b = write_temp_config("multi-b", MULTI_OFFICE);
        let a_str = a.to_string_lossy().into_owned();
        let b_str = b.to_string_lossy().into_owned();

        let options = parse(["-c", a_str.as_str(), "-c", b_str.as_str()]).unwrap();
        let configs = build_configs(&options).unwrap();

        assert_eq!(configs.len(), 2);
        assert_eq!(configs[0].get_network_identity().network_name, "home");
        assert_eq!(configs[0].get_hostname(), "file-home");
        assert_eq!(
            configs[0].get_listeners().unwrap()[0].as_str(),
            "tcp://0.0.0.0:11010"
        );
        assert_eq!(configs[1].get_network_identity().network_name, "office");
        assert_eq!(configs[1].get_hostname(), "file-office");
        assert_eq!(
            configs[1].get_listeners().unwrap()[0].as_str(),
            "tcp://0.0.0.0:11011"
        );

        std::fs::remove_file(&a).ok();
        std::fs::remove_file(&b).ok();
    }

    #[test]
    fn cli_network_overrides_target_only_the_named_config_file() {
        let a = write_temp_config("match-a", MULTI_HOME);
        let b = write_temp_config("match-b", MULTI_OFFICE);
        let a_str = a.to_string_lossy().into_owned();
        let b_str = b.to_string_lossy().into_owned();

        let options = parse([
            "-c",
            a_str.as_str(),
            "-c",
            b_str.as_str(),
            "--network-name",
            "home",
            "--hostname",
            "cli-home",
            "--enable-kcp-proxy",
            "--private-group",
            "office#office-secret",
        ])
        .unwrap();
        let configs = build_configs(&options).unwrap();

        assert_eq!(configs.len(), 2);
        assert_eq!(configs[0].get_network_identity().network_name, "home");
        assert_eq!(configs[0].get_hostname(), "cli-home");
        // 未被 --network-name 命中的文件保持原样（节点级开关仍然生效）。
        assert_eq!(configs[1].get_hostname(), "file-office");
        for config in &configs {
            assert_eq!(config.get_flags().enable_kcp_proxy, Some(true));
            assert_eq!(config.get_private_groups().len(), 1);
            assert_eq!(config.get_private_groups()[0].network_name, "office");
        }

        std::fs::remove_file(&a).ok();
        std::fs::remove_file(&b).ok();
    }

    #[test]
    fn multiple_config_files_reject_ambiguous_or_unmatched_cli_network_options() {
        let a = write_temp_config("ambig-a", MULTI_HOME);
        let b = write_temp_config("ambig-b", MULTI_OFFICE);
        let a_str = a.to_string_lossy().into_owned();
        let b_str = b.to_string_lossy().into_owned();

        let ambiguous = parse([
            "-c",
            a_str.as_str(),
            "-c",
            b_str.as_str(),
            "--hostname",
            "x",
        ])
        .unwrap();
        assert!(build_configs(&ambiguous).is_err());

        let unmatched = parse([
            "-c",
            a_str.as_str(),
            "-c",
            b_str.as_str(),
            "--network-name",
            "other",
        ])
        .unwrap();
        assert!(build_configs(&unmatched).is_err());

        // 节点级开关不需要 --network-name，作用于所有实例。
        let global_only = parse([
            "-c",
            a_str.as_str(),
            "-c",
            b_str.as_str(),
            "--no-tun",
            "--enable-kcp-proxy",
        ])
        .unwrap();
        let configs = build_configs(&global_only).unwrap();
        assert_eq!(configs.len(), 2);
        for config in &configs {
            assert_eq!(config.get_flags().no_tun, Some(true));
            assert_eq!(config.get_flags().enable_kcp_proxy, Some(true));
        }

        std::fs::remove_file(&a).ok();
        std::fs::remove_file(&b).ok();
    }

    #[test]
    fn default_listener_is_only_filled_in_for_single_network_runs() {
        let body = r#"
[network_identity]
network_name = "home"
"#;
        let a = write_temp_config("listener-a", body);
        let b = write_temp_config("listener-b", body);
        let a_str = a.to_string_lossy().into_owned();
        let b_str = b.to_string_lossy().into_owned();

        let single = parse(["-c", a_str.as_str()]).unwrap();
        let configs = build_configs(&single).unwrap();
        assert_eq!(configs[0].get_listeners().unwrap().len(), 2);

        let multi = parse(["-c", a_str.as_str(), "-c", b_str.as_str()]).unwrap();
        let configs = build_configs(&multi).unwrap();
        assert!(configs.iter().all(|config| config.get_listeners().is_none()));

        std::fs::remove_file(&a).ok();
        std::fs::remove_file(&b).ok();
    }
}
