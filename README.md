<p align="center">
  <img src="apps/desktop/public/brand-icon.png" alt="FilmClasp 影夹" width="88" height="88" />
</p>

<h1 align="center">FilmClasp（影夹）</h1>

<p align="center">
  轻量、零卡顿的跨平台截屏缓存与自建双端互通相架 · 面向 <strong>macOS 14+ (Apple Silicon)</strong> 与 <strong>Windows 11 (x64)</strong>
</p>

---

## 这是什么？

**FilmClasp（影夹）** 把你最近截取的 **5–10 张截图** 像暗房底片一样夹在屏幕右侧的自动隐藏晾晒绳上，支持基础轻标注（框选 / 马赛克 / 文字），并可通过**你自己的轻量 Docker 服务端**实现 Mac 与 Windows 双端秒级互通——**无需注册账号密码，两端录入同一服务器地址即刻同步**。

### 核心特性
- **流畅优先的定格截屏**：全局热键瞬间抓屏并以原始 RGBA 二进制直传预热遮罩窗口，零 Base64 / PNG 主路径卡顿；自动吸附可见顶级窗口，支持拖拽选区与八方向微调。
- **克制的轻标注引擎**：原生 Canvas 矩形框、像素马赛克、文字标注（支持 macOS 全屏 Space 中文 IME）与多步撤销；确认即写入系统剪贴板并落入相架。
- **右侧无底框暗房晾晒相架**：
  - 鼠标移至屏幕右缘平滑展开，所有缩略图统一 `4:3` 菲林比例夹挂在细绳上，秩序清爽；
  - 鼠标划过即在左侧弹出完整原始比例放大预览台；
  - **单击复制无损原图，按住拖拽（> 5px）直接拉入微信、浏览器、Finder、资源管理器等任意应用**；
  - 固定窗口尺寸 + 纯 GPU 合成动效，不抢占当前活跃窗口焦点。
- **远控场景下的双引擎热键防抢占**：
  - **macOS**：Carbon `RegisterEventHotKey`（免辅助权限即可响应）+ `CGEventTap`（授权后自动每 2 秒自愈防远控抢键）双引擎协同去重；
  - **Windows 11**：Win32 `RegisterHotKey` + 低级键盘钩子 `WH_KEYBOARD_LL` + 前台切换重挂协同，确保切回本地应用或打开偏好设置时全局热键持续有效。
- **两阶段自建同步（免账号直连）**：
  - 单 Docker 容器（Axum + SQLite + 本地文件），仅需几十 KB 的 WebP 缩略图 1 秒内率先抵达另一台设备，无损 PNG 后台补齐；
  - 同时支持**已有域名 / 现有 Nginx·Caddy 443 反代**与**无域名裸 IP + 自签 TLS 指纹一键信任**；
  - 按服务器地址严格隔离本地缓存，纯本地历史截图绝不会在接入同步时误传。

### 明确不做的事
- 不做重型长截屏、录屏、OCR、云盘历史归档或多用户社交体系；
- 不内置任何第三方托管服务或默认公网服务器地址；
- 不靠提权（UAC 管理员）强抢全局钩子，保全 Windows 跨应用文件拖放。

---

## 支持平台与实测基线

| 平台 | 架构与最低系统版本 | 安装包形态 |
| :--- | :--- | :--- |
| **macOS** | Apple Silicon (`aarch64-apple-darwin`) · **macOS 14.0+** | `FilmClasp_0.1.0_aarch64.dmg` |
| **Windows** | x64 (`x86_64-pc-windows-msvc`) · **Windows 11** | `FilmClasp_0.1.0_x64-setup.exe` |
| **同步服务端** | Linux `amd64` / `arm64`（Docker） | 单容器镜像（1 GB+ 内存即可流畅运行） |

> 当前开源版本仅针对 **macOS 14+ (Apple Silicon)** 与 **Windows 11 (x64)** 完成实机验证，暂不承诺 Intel Mac、Windows 10 或 Windows HDR 色彩映射兼容。

---

## 安装与首次使用说明

> **关于未签名 / 未公证提示**：当前 `v0.1.0` 免费开源版本未购买付费 Apple Developer ID 公证与 Windows EV 代码签名证书，首次运行系统会弹出安全提示，属正常现象。建议先对照 Release 中的 `SHA256SUMS.txt` 校验文件完整性。

### macOS
1. 打开 `FilmClasp_0.1.0_aarch64.dmg`，将 `FilmClasp.app` 拖入「应用程序」。
2. 首次启动若提示“无法验证开发者”，请**右键 → 打开**，或在终端执行：
   ```bash
   xattr -cr /Applications/FilmClasp.app
   ```
3. 打开右上角菜单栏图标 →「偏好设置」，在**系统权限与热键诊断**卡中开启「屏幕录制」权限并点击「重启」生效；如需在远程桌面切回时防抢键，可按需开启「辅助功能」。

### Windows 11
1. 运行 `FilmClasp_0.1.0_x64-setup.exe`（若弹出 SmartScreen 提示，点击「更多信息 → 仍要运行」）。
2. 默认截屏快捷键为 `Alt+Shift+X`，呼出相架为 `Alt+Shift+S`，可在右下角托盘图标 →「偏好设置」中自定义。

---

## 自建同步服务端（1 分钟部署）

只需在一台自己的 Linux 服务器（如腾讯云 / 阿里云轻量机或内网 NAS）部署服务端，Mac 与 Windows 客户端填入同一地址即可实时同步。

### 方式一：复用现有 Nginx / Caddy 443 HTTPS（推荐公网部署）

> **安全建议**：因为同步服务端采用免账号直连设计，若暴露到公网，**强烈建议挂载在随机生成的长子路径下**（例如 `openssl rand -hex 12` 生成 `/fc-9f3a7c12d84b6e05/`），防止被公网扫描器猜到路径。

1. 启动服务端容器（仅监听本机回环 `127.0.0.1:18448`，由反代终结 HTTPS）：
   ```bash
   cd apps/server
   SNAPSHELF_TLS_MODE=plain docker compose -f docker-compose.yml up -d --build
   ```
   （将 `docker-compose.yml` 中的端口改为 `127.0.0.1:18448:8443` 或按需自定义 `docker-compose.override.yml`。）

2. 在现有 Nginx 443 `server` 块中加入随机子路径反代（注意开启 WebSocket 升级与大体积上传）：
   ```nginx
   location ^~ /fc-替换为你的随机串/ {
       proxy_pass http://127.0.0.1:18448/;
       proxy_http_version 1.1;
       proxy_set_header Upgrade $http_upgrade;
       proxy_set_header Connection "upgrade";
       proxy_set_header Host $host;
       proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
       proxy_set_header X-Forwarded-Proto $scheme;
       proxy_read_timeout 3600s;
       client_max_body_size 25m;
   }
   ```
   若使用 Caddy，可参考 [`apps/server/Caddyfile.example`](apps/server/Caddyfile.example)。

3. 在 Mac 和 Windows 客户端的「偏好设置 → 同步」中直接填入：
   ```text
   https://你的域名或IP/fc-替换为你的随机串
   ```
   证书指纹留空，点击「检测 → 连接并开启 Mac / Windows 互通」即可。

### 方式二：无域名裸 IP + `8443` 端口（开箱自签 TLS）

1. 在云服务器防火墙放行 `TCP 8443`（更推荐仅对 Tailscale / 内网开放）。
2. 在服务器执行：
   ```bash
   cd apps/server
   export SNAPSHELF_TLS_SAN="你的服务器公网IP"
   docker compose up -d --build
   docker compose logs filmclasp-server
   ```
3. 在桌面端「偏好设置 → 同步」填入 `https://你的IP:8443`，点击「检测 → 一键信任」自动填入自签证书 SHA-256 指纹后连接即可。

> **低内存云服务器编译提示（2 GB RAM）**：在 `Dockerfile` 或构建命令中限制并发任务数可避免 Rust 编译 OOM，例如设置 `CARGO_BUILD_JOBS=2` 与 `CARGO_PROFILE_RELEASE_LTO=off`。

---

## 目录结构

```text
.
├── Cargo.toml                            # Rust Workspace
├── crates/snapshelf-protocol/            # 客户端与服务端共享协议、UUID 校验、WS 事件与 TLS 指纹校验
├── apps/desktop/                         # Tauri 2 桌面客户端（React 19 + TS + Tailwind v4 + Rust）
│   ├── src/overlay/                      # 定格遮罩、窗口吸附与原生 Canvas 标注引擎
│   ├── src/shelf/                        # 右侧无底框暗房晾晒绳与悬停放大台
│   ├── src/settings/                     # 迷你偏好设置、macOS 权限诊断与免账号同步配置
│   └── src-tauri/src/                    # Rust 系统层（capture / cache / sync / platform/{macos,windows}）
├── apps/server/                          # 自建免账号同步服务端（Axum + SQLite + Docker）
├── scripts/build-windows.ps1             # Windows 11 一键检查与 Release 打包脚本
├── DESIGN.md                             # 暗房菲林设计系统规范
└── SECURITY.md                           # 免账号直连部署与安全边界说明
```

*(注：内部 Rust crate 与环境变量沿用早期开发代号 `snapshelf-*` / `SNAPSHELF_*`，对外应用名、主二进制与安装包统一为 `FilmClasp`。)*

---

## 从源码构建

前置依赖：**Node.js 22+**、**Rust stable (≥ 1.88)**；Windows 需安装 Visual Studio Build Tools（C++ 桌面开发组件）与 WebView2 Runtime。

### 1. 前端检查与测试
```bash
cd apps/desktop
npm install
npm run typecheck
npm test
npm run build
```

### 2. Rust 测试与双端打包
```bash
# 运行全工作区单元测试
cargo test --workspace

# macOS (Apple Silicon) Release 打包
cd apps/desktop && npm run tauri -- build --target aarch64-apple-darwin

# Windows 11 (x64) Release 打包
powershell -ExecutionPolicy Bypass -File scripts/build-windows.ps1
```

---

## License

本项目采用 [MIT License](LICENSE) 开源。
