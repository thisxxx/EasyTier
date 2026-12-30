# 与官网 EasyTier/EasyTier 的差异（README-MODS）

本文件**只列本 fork 相对官网 `EasyTier/EasyTier` 不同的部分**；与官网一致的代码、参数和功能不在此列。官网 `README.md` / `README_CN.md` 保持原样。

## main 分支的差异

### 1. 私组（官网无此功能）

- `easytier/src/core.rs`：新增 `--private-group <NAME#SECRET>`（可重复，也支持裸 `NAME` 按名字放行、`NAME#` 空密钥）、`parse_private_group_opt()`，并合并进配置（CLI 优先）；`easytier/locales/app.yml` 增对应中英帮助文案。
- `easytier-core/src/config/mod.rs`：新增 `PrivateGroupConfig` 及 `secret_digest()`（用与 `NetworkIdentity` 相同的摘要算法，不比较明文密钥）。
- `easytier-core/src/config/toml.rs`、`config/peers.rs`、`peers/context.rs`、`instance/config.rs`：支持 `[[private_group]]` 白名单，经 `PeerRuntimeSnapshot` / `PeerContext::private_groups()` 传到握手层。
- `easytier-core/src/peers/peer_manager.rs`：`private_mode` 下，除本地密钥与可信凭据外，白名单命中的外来网络也放行（带密钥条目需对端 `secret_digest` 匹配）；2.7.2 起上游改用 RAII `ReservedPeerId`，故本 fork 的拒绝分支**不调用**已删除的 `release_reserved_peer_id()`。
- `deploy/config.toml`：私组配置模板。

### 2. `list-foreign` 输出 hostname / ipv4（官网不显示）

- `easytier-proto/proto/api_instance.proto`：`ForeignNetworkEntryPb` 增 `repeated Route routes = 5`。
- `easytier-core/src/peers/foreign_network/mod.rs`、`management/instance_rpc/mod.rs`：`ForeignNetworkEntryInfo` 增 `routes`（取外来网络 OSPF 路由表），新增 `core_route_to_api()` 补回 `next_hop_peer_id / cost / path_latency` 等字段。
- `easytier/src/easytier-cli.rs`：`peer list-foreign` 输出增加 `hostname`、`ipv4` 两列。

### 3. compact KCP 修复

- `easytier/src/instance/config.rs`：`compact_runtime_core_host_config()` 中 `config.kcp_enabled` 由写死 `false` 改为 `cfg!(feature = "kcp")`。上游 `runtime_flags()` 会据此把 `enable_kcp_proxy` 压回 `false`，导致精简构建里 KCP 代理一直不生效。

### 4. CI 移除 powerpc64le 目标

- `.github/workflows/core.yml`：matrix 删除 `powerpc64le-unknown-linux-musl` / `linux-ppc64le`，mimalloc 判定正则去掉 `powerpc64le`；不再发布 `easytier-linux-ppc64le.zip`。

### 5. fork 安装脚本

- `script/install.sh`：版本查询改 `https://api.github.com/repos/thisxxx/EasyTier/releases/tags/core-latest`，下载改 `https://github.com/thisxxx/EasyTier/releases/download/core-latest/easytier-linux-${ARCH}.zip`（不带版本号后缀）；兼容 fork zip 的扁平布局（无 `easytier-linux-${ARCH}/` 内层目录），`INSTALL()`/`UPDATE()` 均做两级目录回退。
- 安装 / 更新命令（装的是带私组的 fork 版，不是官网版）：
  ```sh
  # 基本安装（更新：把 install 换成 update）
  curl -fsSL "https://github.com/thisxxx/EasyTier/blob/main/script/install.sh?raw=true" | sudo bash -s install

  # 遇到 curl (18) HTTP/2 stream not closed cleanly 时用 HTTP/1.1 + 重试，并优先走 raw 直链
  curl -fsSL --http1.1 --retry 5 --retry-all-errors \
    "https://raw.githubusercontent.com/thisxxx/EasyTier/main/script/install.sh" \
    | sudo bash -s install

  # 更稳：先下载、语法校验再执行，避免管道中断执行半截脚本
  curl -fL --http1.1 --retry 5 --retry-all-errors -o /tmp/easytier-install.sh \
    "https://github.com/thisxxx/EasyTier/blob/main/script/install.sh?raw=true"
  bash -n /tmp/easytier-install.sh && sudo bash /tmp/easytier-install.sh install

  # 二进制默认直连 GitHub 下载（curl -fL --http1.1 -C -，断点续传 + 最多 10 次重试，
  # 低速 30s 自动重来；失败时保留 /tmp/easytier_tmp_install.zip，重跑同一命令即可续传）；
  # 需要代理时传 --gh-proxy <代理地址>；--no-gh-proxy 保留兼容（默认即直连）
  # 卸载（会删整个安装目录含 config，先备份私组配置）：sudo bash /tmp/easytier-install.sh uninstall
  ```

### 6. 新增滚动发布工作流与 README

- `.github/workflows/publish-core.yml`：把 full 全平台产物挂到滚动 prerelease `core-latest`（含私组）。
- `README-MODS.md`：本文件。

## feature/lite 分支额外的差异

### 7. 新增精简版 `easytier-contrib/easytier-lite`（官网无此目录）

- `src/main.rs`：手写参数解析（无 clap / 无 config server）、多实例构建。支持 `-c/--config-file` 多配置文件（重复、逗号、多路径，每文件一个并发实例；单文件时 CLI 覆盖同名文件字段且缺省补 `tcp+udp 0.0.0.0:11010`，多文件时网络级参数按 `--network-name` 匹配、节点级开关与 `--private-group` 作用于全部）、自有 `--private-group` 与 `--console-log-level`（仅控制台日志）、`--no-tun`（无 `--tun`）、与官网对齐且默认全关的 `--latency-first/--enable-exit-node/--exit-nodes/--relay-all-peer-rpc/--enable-kcp-proxy/--private-mode`。
- `Cargo.toml`：自有版本序列（现 `0.3.5`），裁剪 feature 列表（`aes-gcm, dhcp-ipv4, dns-resolver, icmp-proxy, kcp, logging, management-rpc, proxy-cidr-monitor, smoltcp, tcp-hole-punch, tun`；未启用 `derp`）。
- `luci/`：OpenWrt LuCI 页面、init 脚本、UCI 配置与打包脚本 `build-ipk.py`；init 传 `--enable-kcp-proxy`、`--exit-nodes`、`--private-mode` 等，不传 `--tun`，默认开 `private_mode=1`；OpenWrt 安装 `opkg install luci-app-easytier-lite_*.ipk`。
- `README.md`、`PITFALLS.md`：精简版说明与踩坑记录。

### 8. 核心侧 lite 专属补丁

- `easytier/src/common/log/mod.rs`：新增 `init_console_with_level()`，文件日志 `FileSink::disabled()`。
- `easytier-core/src/config/toml.rs`：`ConfigLoader::set_private_groups()` 默认空实现（供 lite 使用）。

### 9. 构建与发布工作流 / workspace 配置

- `.github/workflows/lite.yml`：自有 `LITE_VERSION`（0.3.5）、`--profile mini`（opt-level z + LTO + panic=abort + strip）+ UPX、Windows 无 `unzip` 时回退 `Expand-Archive`、release 说明含 `-c/--config-file` 多文件说明。
- 根 `Cargo.toml`：workspace 增加 lite 成员，`profile.mini` 对 `aes-gcm`、`smoltcp` 单独 `opt-level = 3`。
