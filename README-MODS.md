# EasyTier fork 自研修改记录（README-MODS）

> 本文件记录 `thisxxx/EasyTier` fork 相对上游 `EasyTier/EasyTier` 的**全部自研修改**，用于同步上游、升级设备与交接时逐项核对。官网 `README.md` / `README_CN.md` 保持原样，同步上游时不要覆盖本文件。
>
> 组织方式：每个模块按「位置（文件）—行为—验回方法」描述。文中行号对应本记录核实时的代码版本（main `19357238` / lite-policy `d336b04a`），跨版本同步后以文件内容和符号名为准。

---

## 0. 总体策略、分支与版本

- **fork 来源**：`thisxxx/EasyTier`，上游 `EasyTier/EasyTier`（remote `upstream/main`）；origin 为 `https://github.com/thisxxx/EasyTier.git`。
- **版本序列**：
  - `main`：跟随官网版本，当前 **2.7.2**（`easytier/Cargo.toml:6`、`easytier-core/Cargo.toml:6`）。
  - `feature/lite`（本地工作分支 `lite-policy`，worktree `D:/EasyTier-litecfg`）：自有版本序列，当前 **0.3.5**（`easytier-contrib/easytier-lite/Cargo.toml:4`、`.github/workflows/lite.yml:25`）；基线已 rebase 到上游 2.7.2（main `b8709500`）。
- **核心原则**：**「更新＝在保留自有修改特性前提下同步上游，更新完逐项验回」**。任何上游合并 / rebase 之后，必须按第 8 节清单逐条验证，禁止直接用官网 release 二进制替换设备上的 fork 二进制（官网 full 包没有 `--private-group`，会破坏私组准入）。
- **同步可用 diff 基线**：`git diff remotes/upstream/main...main`（main 自研全量）与 `git diff main...lite-policy`（lite 自研全量）。两个 worktree 各存一份本文件：`D:/EasyTier/README-MODS.md`、`D:/EasyTier-litecfg/README-MODS.md`。
- **当前线上状态（2026-12-30 完成，操作前须复查）**：Actions 已恢复。main 2.7.2（`301e80c1` + 私组 RAII guard 修复）已构建发布到 `core-latest`，x86_64 zip 32,287,341 B（较 2.7.1 +3.41%）；250 四组件已升至 `2.7.2-301e80c1-20261230`，私组/list-foreign/config.toml/`web_enabled=0`/监听全部验回通过，旧二进制备份 `/root/et-bak-20261230/`。feature/lite 0.3.5（`a457ffa5`）已发布 `lite-v0.3.5-20261230-a457ffa`，mipsel zip 2,207,605 B（+1.51%）、mipsel_24kc ipk 2,216,550 B，产物在 `D:/core-272/`、`D:/lite-035/`。

---

## 1. 私组（核心自研）

**目标**：`private_mode = true` 时，除本地密钥与可信凭据外，额外放行白名单中的外来网络（跨 network_name / 跨密钥的中继互通），同时不泄露本地真实网络名。

### 1.1 CLI 与解析

- 文件：`easytier/src/core.rs:170`（`parse_private_group_opt`）、`easytier/src/core.rs:218`（`NetworkOptions::private_group`）、`easytier/src/core.rs:799-801`（合并到配置，CLI 优先于配置文件）；帮助文案 `easytier/locales/app.yml:37`（`core_clap.private_group`，中英双语）。
- 行为：`--private-group <NAME#SECRET>`，可重复传入。解析规则（full core）：`NAME#SECRET` → `network_name=NAME, network_secret=Some(SECRET)`；**不带 `#` 的裸 `NAME`** → `network_secret=None`，仅按网络名放行；`NAME#` → 空字符串密钥。空条目 / 空网络名报错。
- `PrivateGroupConfig` 定义在 `easytier-core/src/config/mod.rs:261`，`secret_digest()`（`:272`）用与 `NetworkIdentity` 相同的摘要算法计算网络名+密钥的 digest，**不比较明文密钥**。

### 1.2 TOML 白名单与配置传递

- 文件：`easytier-core/src/config/toml.rs:9,136,482,628,927`、`easytier-core/src/config/peers.rs:248`、`easytier-core/src/peers/context.rs:89,616,840`、`easytier-core/src/instance/config.rs:282`。
- 行为：TOML 支持 `[[private_group]]` 条目（`network_name` 必填，`network_secret` 可选；无密钥时启动打 warning，仅按名字放行）。`ConfigLoader::get_private_groups()` 默认返回空 Vec（保持旧行为）；`TomlConfig::set_private_groups()` 供 CLI 覆盖；配置通过 `PeerRuntimeSnapshot.private_groups` 与 `PeerContext::private_groups()` 传到握手准入层。部署模板见 `deploy/config.toml`。

### 1.3 握手准入与 2.7.2 RAII guard（**易回归重点**）

- 文件：`easytier-core/src/peers/peer_manager.rs:2164-2203`（`PeerConnectionAdmission`）。
- 行为：`foreign_network_allowed = conn.matches_local_network_secret() || trusted_foreign_credential`；`private_group_allowed` 要求 `private_mode` 开启、对端声明的 `peer_network_name` 命中白名单，且当条目有 `network_secret` 时，对端 `peer_identity.secret_digest()` 必须等于该条目 `secret_digest()`（无密钥条目直接按名字放行）。命中时打印 `foreign network admitted by private_group allow list`。三者均不满足才返回 `Error::SecretKeyError("private mode is turned on, foreign network secret mismatch")`。
- **2.7.2 关键差异**：上游改用 RAII `ReservedPeerId`（`peer_manager.rs:1989`，`impl Drop` 在 `:1994`；预留点在 `:2136`），函数返回时自动释放 peer id 预留。**私组拒绝分支不要再调用已删除的 `release_reserved_peer_id()`**（修复提交 `19357238`）；合并上游冲突时保留 `trusted_foreign_credential` 与 `private_group_allowed` 两个条件并存。

### 1.4 验回方法

1. `easytier-core --help | grep private-group` 应出现 `--private-group <NAME[#SECRET]>`；`/usr/bin/easytier-core --version` 为 fork 构建（不能是官网原版）。
2. `grep -n "private_group_allowed\|private_group" easytier-core/src/peers/peer_manager.rs easytier-core/src/config/toml.rs easytier/src/core.rs` 均在位；`grep -n release_reserved_peer_id easytier-core/src/peers/peer_manager.rs` **不应出现调用**。
3. 设备上 `/etc/easytier/config.toml` 的 `[[private_group]]` 条目与 `private_mode = true` 完整保留；用白名单内网络与白名单外网络分别握手，验证放行/拒绝。

---

## 2. pg12 自研：`easytier-cli peer list-foreign` 显示 hostname / ipv4

- 位置与行为（全链路 5 个文件）：
  - `easytier-proto/proto/api_instance.proto:160`：`ForeignNetworkEntryPb` 新增 `repeated Route routes = 5`。
  - `easytier-core/src/peers/foreign_network/mod.rs:311,1302`：`ForeignNetworkEntryInfo` 新增 `routes: Vec<CoreRoute>`，由 `item.peer_map.list_route_infos().await` 填充外来网络自身的 OSPF 路由表（含 hostname / ipv4 / cost）；RPC 转换见 `easytier-core/src/management/instance_rpc/mod.rs:399`。
  - `easytier-core/src/management/instance_rpc/mod.rs:373`：新增 `core_route_to_api()`，手工补回 `From<RoutePeerInfo>` 会清零的 `next_hop_peer_id / cost / path_latency` 及 latency-first 对应字段。
  - `easytier/src/easytier-cli.rs:2412-2431`：`peer list-foreign` 用 `peer_id -> route` 索引，输出格式改为 `peer_id: {}, hostname: {}, ipv4: {}, peer_conn_count: {}, conns: [ {} ]`（查不到显示 `-`）。
- 验回方法：`easytier-cli peer list-foreign`（注意是 `peer` 子命令）中白名单外来 peer 带 `hostname:` 与 `ipv4:` 字段，例如历史实测 `hostname: CSBBG, ipv4: 10.133.233.1/24`。若两列全为 `-`，说明 proto / RPC / CLI 中某一环被上游覆盖。

---

## 3. compact KCP 修复

- 文件：`easytier/src/instance/config.rs:85`（`compact_runtime_core_host_config()`）。
- 行为：`config.kcp_enabled = cfg!(feature = "kcp");`（原为写死 `false`）。上游 `runtime_flags()` 会依据 `kcp_enabled` 把 `enable_kcp_proxy` 压回 `false`，导致 lite 中 `--enable-kcp-proxy` 从未生效；改为跟随编译 feature 后开关才真正可用。
- 验回方法：`grep -n "kcp_enabled = cfg!" easytier/src/instance/config.rs`；lite 二进制启动时带 `--enable-kcp-proxy` 不报参数未知且 KCP 代理生效（编译已启用 `kcp` feature，见 `easytier-contrib/easytier-lite/Cargo.toml`）。

---

## 4. CI 目标调整（移除 powerpc64le）

- 文件：`.github/workflows/core.yml`（matrix 中删除 `powerpc64le-unknown-linux-musl` / `linux-ppc64le` 条目；mimalloc 判定正则由 `^(riscv64|loongarch64|aarch64|powerpc64le)` 改为 `^(riscv64|loongarch64|aarch64)`，约 `:161`、`:271`）。
- 行为：full 构建不再产出 `easytier-linux-ppc64le.zip`，避免该目标编译/打包问题拖累全平台发布。
- 验回方法：`grep -n powerpc64le .github/workflows/core.yml` 应无结果；同步上游后确认未回流。

---

## 5. fork 安装脚本与 `core-latest` 滚动 release（**不可被上游覆盖**）

- 文件：`script/install.sh`（`INSTALL()` 在 `:211,223,230-237`；`UPDATE()` 在 `:415,430,443-449,487-494`）、`.github/workflows/publish-core.yml`（fork 新增）。
- 行为：
  - 版本查询改到 `https://api.github.com/repos/thisxxx/EasyTier/releases/tags/core-latest`；下载改到 `https://github.com/thisxxx/EasyTier/releases/download/core-latest/easytier-linux-${ARCH}.zip`（不再带版本号后缀）。
  - 兼容**扁平 zip 布局**（直接是 `easytier-core` / `easytier-cli`）与上游带 `easytier-linux-${ARCH}/` 内层目录的布局；`INSTALL` 用 `mkdir -p config` + 条件 `mv`，`UPDATE` 对 `NEW_CORE_FILE` 与 `SRC_DIR` 做两级回退，并只 `mv "$SRC_DIR"/easytier-*`，避免覆盖 `config.toml`。
  - 线上安装命令：
    ```sh
    curl -fsSL "https://github.com/thisxxx/EasyTier/blob/main/script/install.sh?raw=true" | sudo bash -s install
    ```
    代理拉不动时追加 `--no-gh-proxy`（`bash -s install --no-gh-proxy`）。
  - `publish-core.yml` 监听 `EasyTier Core`（`workflow_run`）及手动 `workflow_dispatch`，把全平台 full 产物逐平台打 zip 挂到滚动 release `core-latest`（`prerelease: true`，说明含 `private_group`）；必须在 `main` 分支才生效，且容忍 check-only 运行（无产物则跳过）。
- 验回方法：`bash -n script/install.sh`；`grep -n "thisxxx/EasyTier\|core-latest" script/install.sh`；确认 GitHub 线上 raw 链接与 `core-latest` 资产含 `--private-group`；同步上游后若 `script/install.sh` 冲突，**保留 fork 版**。

---

## 6. lite 分支自研（`easytier-contrib/easytier-lite`，0.3.5）

### 6.1 目录与定位

纯命令行、无 clap / 无 config server 的小型路由器中继与子网网关节点，`--profile mini`（opt-level z + LTO + panic=abort + strip）+ UPX，mipsel 二进制约 1.9 MB。相关文件：

- `easytier-contrib/easytier-lite/src/main.rs`（手写参数解析、多实例构建）
- `easytier-contrib/easytier-lite/Cargo.toml`（version `0.3.5`，feature 列表：`aes-gcm, dhcp-ipv4, dns-resolver, icmp-proxy, kcp, logging, management-rpc, proxy-cidr-monitor, smoltcp, tcp-hole-punch, tun`）
- `Cargo.toml`（workspace 成员；`profile.mini` 对 `aes-gcm`、`smoltcp` 单独 `opt-level = 3`）
- `easytier-contrib/easytier-lite/luci/`：`data/etc/init.d/easytier-lite`、`data/etc/config/easytier-lite`、`data/usr/lib/lua/luci/model/cbi/easytier_lite.lua`、`controller/easytier_lite.lua`、`easytier_lite/i18n.lua`、`control.in`、`conffiles`、`postinst`、`prerm`；打包脚本 `build-ipk.py`
- `.github/workflows/lite.yml`、`easytier-contrib/easytier-lite/README.md`、`PITFALLS.md`（26 条踩坑与版本演进记录）
- 配套核心侧补丁（lite 分支相对 main 独有）：`easytier-core/src/config/toml.rs:142,940`（`ConfigLoader::set_private_groups` 默认空实现 + `TomlConfig` 实现）、`easytier/src/common/log/mod.rs:72`（`init_console_with_level`，`FileSink::disabled()` 无文件日志）。

### 6.2 多配置文件（0.3.4 起，当前 0.3.5 保留）

- `-c/--config-file`：支持重复 `-c`、逗号分隔、单个 `-c` 后跟多个路径；每份 TOML 启动一个独立网络实例（`native_compact_instance_manager_with_runtime` + `ConfigFileControl::STATIC_CONFIG`）。
- 单文件：命令行显式参数覆盖同名文件字段；**仅单网络且文件未配置 listeners 时**补默认 `tcp://0.0.0.0:11010` + `udp://0.0.0.0:11010`。
- 多文件：网络级参数（`--network-name/--network-secret/--hostname/--ipv4/-d/--peers/--listeners/--no-listener/-n/--exit-nodes`）按 `--network-name` 匹配目标文件覆盖，未给 `--network-name` 却传了这些参数会报错；节点级开关与 `--private-group` 作用于全部实例；多文件不自动补默认 11010，每份配置需自带 listeners / IPv4 / hostname / peers。

### 6.3 参数策略与 LuCI

- **自有参数保留**：`--private-group <NAME#SECRET>`（可重复；`NAME#` 或裸 `NAME` 按名字放行）、`--console-log-level`（默认 `info`，仅控制台无文件日志）、`--no-tun`、**无 `--tun` 参数**（默认开 TUN，传 `--no-tun` 才关闭）。
- **与官方对齐且默认全关、不写死**：`--latency-first`、`--enable-exit-node`、`--exit-nodes`（别名 `--exit-node`）、`--relay-all-peer-rpc`、`--enable-kcp-proxy`（别名 `--kcp-proxy`）、`--private-mode`；`FlagsPatch` 仅对显式传参写 `Some(true)`，保留配置文件自身设置。CLI 默认 `private_mode` 关闭，但 OpenWrt init 脚本默认 `private_mode=1` 以兼容存量部署。
- **LuCI（VPN → EasyTier Lite）**：`kcp_proxy`、`exit_nodes`、`enable_exit_node`、`relay_all_peer_rpc`、`latency_first`、`private_mode` 等选项，另有 `tun`、`no_listener`、`private_groups`、`console-log-level`；init 脚本不传 `--tun`，而是按 UCI `tun` 决定是否传 `--no-tun`。中文界面由 `i18n.lua` 按平台语言切换，无需 `.lmo`。

### 6.4 Windows 兼容与发布

- `.github/workflows/lite.yml:190-193`：Windows runner 上无 `unzip` 时回退 `powershell.exe ... Expand-Archive -Force -LiteralPath 'upx.zip' ...`。
- release tag 为 `lite-v${LITE_VERSION}-${DATE}-${SHA7}`，正文模板说明 `-c/--config-file` 多实例、`--private-group`、UPX 打包与 `opkg install luci-app-easytier-lite_*.ipk`；ipk 目标含 `mipsel_24kc` 等。

### 6.5 验回方法

1. `easytier-lite --version` 与 `Cargo.toml` / `lite.yml` 的 `LITE_VERSION` 一致（现 0.3.5）；`easytier-lite --help` 含 `-c/--config-file`、`--private-group` 及全部官方对齐参数，且不含 `--tun`。
2. 单文件与多文件各跑一次：多文件时确认启动日志 `instances=[...]` 数量等于配置文件数、各监听端口分别就绪；不带 `--network-name` 传网络级覆盖参数应报错。
3. 检查 LuCI 页面五项开关与 `kcp_proxy` / `exit_nodes` / `private_groups` 可保存并触发 `/etc/init.d/easytier-lite restart`；init 脚本参数中无 `--tun`。
4. 同步 main 到 lite-policy 后，复核 `easytier-core/src/config/toml.rs` 的 `set_private_groups` 与 `easytier/src/common/log/mod.rs` 的 `init_console_with_level` 没有被覆盖。

---

## 7. 发布与设备策略（**红线**）

- **`core-latest`**：fork 滚动 release，必须是包含私组的 **full** 构建（core/cli/web/web-embed，逐平台 zip）；不要用官网 release 覆盖，也不要用 lite 二进制充当 full。
- **250（`10.31.102.250`，ImmortalWrt x86_64，FULL 版）**：
  - 运行 full；`uci` 中 `web_enabled=0` 是**用户主动关闭**，升级时**严禁改动或擅自重新开启**，web 进程保持不运行。
  - `/etc/easytier/config.toml` 与其中私组配置（历史基线 `z/z1234`、`hwh/hwh1234`）**不可覆盖**；升级前后核对 MD5（历史基线 `580119844a8e09cf5878c31c7d59d307`，以当前设备实测为准）。
  - 设备无 sftp-server，scp 异常时可用 paramiko SSH `cat > remote` 管道上传；Git Bash 传 `/tmp` 路径需 `MSYS_NO_PATHCONV=1`。升级前备份二进制。
- **K2P**：运行 lite（mipsel），**由用户自行刷固件管理，不要擅自升级或改动**。
- **本地历史产物目录**：`D:/core-271-fix`、`D:/core-272`、`D:/lite-034`、`D:/lite-035`（`D:/core-272` 当前磁盘未见，具体资产以实际目录为准）；`D:/lite-034/mipsel.zip` 为 K2P 用 lite 0.3.4 mipsel 产物。

---

## 8. 更新后验回清单（每次同步上游 / 升级设备逐条执行）

| # | 检查项 | 方法与通过标准 |
|---|--------|----------------|
| 1 | 版本号 | `easytier-core --version` / `easytier-cli --version` 与 `Cargo.toml` 一致（main 现 2.7.2）；lite 用自有版本序列 `easytier-lite --version`（现 0.3.5）且与 `lite.yml` 一致 |
| 2 | `--private-group` 参数 | `easytier-core --help \| grep private-group`；`parse_private_group_opt`、`get_private_groups`、`private_group_allowed` 全部在位 |
| 3 | 私组握手准入 | `--private-mode` 下白名单网络可建连、非白名单被拒；`peer_manager.rs` 无 `release_reserved_peer_id` 调用（RAII `ReservedPeerId`） |
| 4 | `list-foreign` 增强 | `easytier-cli peer list-foreign` 输出含 `hostname:` / `ipv4:`（非全 `-`）；proto 的 `ForeignNetworkEntryPb.routes` 与 `core_route_to_api` 在位 |
| 5 | compact KCP | `easytier/src/instance/config.rs` 为 `config.kcp_enabled = cfg!(feature = "kcp");`；lite `--enable-kcp-proxy` 可用 |
| 6 | CI 目标 | `.github/workflows/core.yml` 无 `powerpc64le`；`publish-core.yml` 存在，`core-latest` 资产为含私组的 full 包 |
| 7 | fork 安装脚本 | `bash -n script/install.sh`；API/下载仍指向 `thisxxx/EasyTier` 的 `core-latest`，兼容扁平 zip；**未被官网原版覆盖** |
| 8 | 250 `config.toml` MD5 | 升级前后 `md5sum /etc/easytier/config.toml` 一致（对照历史基线 `58011984...`）；私组条目（`z`、`hwh` 等）完整 |
| 9 | 250 `web_enabled` | `uci get easytier.web_enabled`（或对应配置段）仍为 `0`；web 进程未运行，未擅自改动 |
| 10 | 250 进程 / 监听 / 连通性 | `easytier-core` 进程在跑、`tun0` UP、20110 tcp/udp 监听、路由含 `10.110.110.0/24` 与 `10.110.220.0/24`；`ping` K2P 虚拟 IP `10.144.244.1` 通；`peer list-foreign` 显示对端 hostname/ipv4 |
| 11 | K2P | 仅只读观察，不刷机、不改配置；由用户自行管理 |
| 12 | lite 多配置与参数 | `-c` 多文件并发实例数正确、各自监听就绪；`--private-group`、`--no-tun`、五项角色/路由开关与 `--console-log-level` 正常；LuCI 无 `--tun`、init 默认 `--private-mode`；`lite.yml` 的 Expand-Archive 与 release 模板仍在 |

---

## 9. 同步上游要点速记

1. `main` 合并上游时用 `git diff remotes/upstream/main...main` 逐条对照本文件；已知高频冲突文件：`easytier/src/core.rs`、`easytier-core/src/config/toml.rs`、`easytier-core/src/peers/peer_manager.rs`、`script/install.sh`。冲突解法均为「双保留上游改动 + 自研功能」。
2. `lite-policy` rebase 到新 `main` 后，检查 6.1 末尾两处核心侧 lite 补丁以及 `easytier/src/instance/config.rs` 的 KCP 修复；版本号只在 lite 自有序列内 bump（`Cargo.toml` + `.github/workflows/lite.yml` + `PITFALLS.md`）。
3. 本地 `D:/EasyTier`（main）与 `D:/EasyTier-litecfg`（lite-policy）各保留一份本文件，改动时同步两份；**不要执行 git commit/push 之外的破坏性操作，也不要覆盖设备 `config.toml`**。
