# Onyx 播放器

一个面向 Linux 的原生本地音视频播放器。**应用层只使用 Rust**，Cargo 管理，直接链接系统
FFmpeg（libav*）做解复用/解码/色彩转换，`cpal` 输出音频，`egui`（OpenGL）绘制界面。

不封装 mpv/VLC/GStreamer，也不调用 `ffplay` 之类的命令行播放器：解封装、解码、音视频同步、
DSP、字幕渲染、界面交互全部由本工程实现。

```
src/media/   libav 封装：解复用 · 解码后端 · 硬解 · 解码线程 · 时钟
src/audio/   cpal 输出 · 10 段均衡器 · SOLA 变速不变调
src/subtitle/ SRT / ASS(SSA) 解析 · 同名字幕发现
src/video/   CPU 色彩滤镜链（亮度/对比度/伽马/饱和度/灰度/锐化）
src/ui/      egui 面板 · 矢量图标 · 内置文件浏览器 · 设置窗口
src/app.rs   状态与胶水层
```

---

## 1. 功能

| 模块 | 能力 |
|---|---|
| 播放控制 | 播放/暂停、停止、拖动或点击进度条跳转、±5s / ±30s、逐帧、播放模式（单个/单曲循环/列表循环）、随机 |
| 画面 | 适应窗口 / 原始大小 / 拉伸 / 铺满裁剪、全屏（F）、窗口置顶、拖放打开 |
| 音量与音质 | 0–100% 音量、静音、10 段图示均衡器（±24 dB，实时生效）、0.25×–4× 变速**不变调**（SOLA） |
| 字幕 | 外挂 SRT / ASS / SSA；同名字幕自动加载；多轨道切换；显示/隐藏；延迟 ±0.5s（可到 ±60s）；字号倍率；ASS 对齐 `\an`、`\pos`、`\fs`、`\c`、`\b`、`\i` |
| 画面滤镜 | 亮度、对比度、伽马、饱和度、灰度、锐化；中性参数时整链跳过 |
| 播放列表 | 添加文件/文件夹、上移下移、移除、清空、随机、双击播放、M3U/M3U8 导入导出、右键在文件管理器中显示 |
| 其他 | PNG 截图（控制栏按钮 / Ctrl+S / 菜单）、播放历史与断点续播（最近播放可单条移除或清空）、可自定义快捷键、硬件解码开关（VA-API → NVDEC 探测，Vulkan 需显式开启；状态栏显示实际后端，失败自动回退软解）、真正无边框全屏、外部再次打开视频时默认由当前窗口接手（设置可改为新开窗口） |
| 交互反馈 | 播放/暂停/停止/静音/倍速/硬解切换/缩放都有顶部浮层提示（带符号，1.8s 淡出）；控制栏图标随状态高亮 |

对标 QQ影音的完整功能对照表（含"已实现 / 部分实现 / 未实现"和差异说明）见
[docs/FEATURES.md](docs/FEATURES.md)。

---

## 2. 快速开始

```bash
./scripts/install-deps.sh            # 先看要装什么
sudo ./scripts/install-deps.sh --apply
./scripts/build.sh                   # 产出 target/release/onyx
./target/release/onyx 影片.mkv
```

无界面先验证解码链路是否通：

```bash
./target/release/onyx --selftest 影片.mkv
```

---

## 3. 依赖

| 依赖 | 版本 | 用途 |
|---|---|---|
| Rust | ≥ 1.80（edition 2021） | 编译 |
| FFmpeg 开发库 | 7.x / 8.x / 9.x | `libavformat` `libavcodec` `libavutil` `libswscale` `libswresample` |
| ALSA 开发库 | 1.2+ | `cpal` 输出（PulseAudio/PipeWire 通过 ALSA 兼容层） |
| X11 / Wayland / xkbcommon 开发库 | — | 窗口与输入（winit） |
| OpenGL（Mesa） | 1.2+ | egui 的 glow 渲染后端 |
| libclang | 任意 | `ffmpeg-sys-next` 在构建期用 bindgen 生成绑定 |
| pkg-config、gcc、make | — | 构建 |

各发行版的安装命令由 `scripts/install-deps.sh` 给出并可直接执行（Debian/Ubuntu、Arch、
Fedora、openSUSE、Void）。中文界面需要系统里有一个 CJK 字体（Debian 系：
`fonts-noto-cjk`，Arch：`noto-fonts-cjk`）；找不到时程序仍可运行，只是中文显示为方块，
启动日志会给出提示。

---

## 4. 构建

```bash
./scripts/build.sh              # release
./scripts/build.sh debug        # 开发用，快
cargo build --release           # 等价于脚本
```

release profile 已为低配机器调好：`opt-level=3`、`lto="thin"`、`codegen-units=1`、
`panic="abort"`、`strip="symbols"`；`dev` profile 里把依赖设为 `opt-level=2`，这样调试
构建也能实时播放。

> **关于 `.cargo/config.toml`**
> 本机是离线环境，仓库里带了一个 `.cargo/config.toml`，把 crates.io 指向工作区外的
> vendored 源码目录。它只服务于这台机器：**换机器时删掉 `.cargo/` 目录**，
> 让 Cargo 正常从 crates.io 取包即可（`Cargo.toml`、`Cargo.lock` 都是标准内容）。

---

## 5. 运行

```bash
onyx                       # 打开空窗口，拖入文件或 Ctrl+O
onyx 影片.mkv              # 直接播放
onyx 播放列表.m3u          # 导入播放列表并播放第一项
onyx --selftest 影片.mkv   # 无界面解码自检
onyx --version | --help
```

配置文件 `~/.config/onyx/config.json`，播放历史 `~/.local/share/onyx/history.json`
（遵循 `XDG_CONFIG_HOME` / `XDG_DATA_HOME`）。两者都是纯 JSON，可手工编辑；写入使用
临时文件 + rename，崩溃不会截断配置。

截图默认存到 `$XDG_PICTURES_DIR/onyx/onyx-YYYYMMDD-HHMMSS.png`。

---

## 6. 快捷键

| 键 | 功能 | 键 | 功能 |
|---|---|---|---|
| `空格` | 播放/暂停 | `F` | 全屏切换 |
| `S` | 停止 | `Esc` | 退出全屏 |
| `←` / `→` | 后退/前进 5 秒 | `Z` | 切换缩放模式 |
| `Shift+←` / `Shift+→` | 后退/前进 30 秒 | `E` | 滤镜开关 |
| `↑` / `↓` | 音量 ±5% | `D` | 逐帧前进 |
| `M` | 静音 | `Ctrl+S` | 截图 |
| `Ctrl+O` | 打开文件 | `L` | 显示/隐藏播放列表 |
| `Ctrl+←` / `Ctrl+→` | 上一个/下一个 | `V` | 切换字幕轨道 |
| `]` / `[` | 倍速 +/− | `C` | 显示/隐藏字幕 |
| `Backspace` | 恢复 1.0× | `.` / `,` | 字幕延后/提前 0.5s |
| `Ctrl+Q` | 退出 | | |

全部 26 个动作都能在「设置 → 快捷键」里重新绑定（点击「修改」后按新键），也能一键恢复
默认。绑定以 `"Ctrl+Shift+O"` 这样的字符串存在 `config.json` 里，可手工编辑。

---

## 7. 验证

```bash
./scripts/verify.sh
```

四步：

1. `cargo test` —— 解析器/滤镜/DSP/播放列表/时间戳的单元测试（含 SRT、ASS、SOLA 变速、
   LUT 灰度、自然排序、时间格式化）。
2. 用 `ffmpeg -f lavfi` 生成测试素材：640×360 H.264+AAC 的 MP4、320×240 MKV、纯音频
   FLAC，外加一个 SRT。
3. 对每个素材跑 `onyx --selftest`：容器解析 → 视频解码 30 帧（校验 RGBA 长度与时间戳
   单调）→ 滤镜链路（比较应用前后平均亮度）→ 音频解码 1 秒（峰值/RMS）→ 音频设备探测
   → **音频时钟连通性**（推 250 ms 静音，确认回调真的在消费帧，否则界面进度会冻住）→
   字幕解析。
4. 若装了 `xvfb-run`，在虚拟 X 里启动界面 12 秒做冒烟测试。

`--selftest` 的输出形如：

```
Onyx 自检 — .verify-out/sample.mp4
FFmpeg n9.0.2
✓ 容器解析 — 含视频 · 时长 6.00s · 640×360 · 25 fps · 视频 h264 / 音频 aac
✓ 视频解码 — 30 帧 640×360 RGBA · 84 包 · 0.6 ms/帧 · 时间戳递增
✓ 滤镜链路 — 亮度 1.0→1.4：平均亮度 126.4→128.9
✓ 音频解码 — 49024 采样帧（立体声）· 峰值 0.09 · RMS 0.062 · 1 ms
✓ 音频设备 — Default Audio Device @ 48000 Hz / 2 ch，环形缓冲 0 帧
✓ 音频时钟 — 180 ms 内回调消费 9728 帧，引擎时钟可推进
✓ 字幕解析 — sample.srt（SRT）2 条，首条 0.50s

结论：全部检查通过
```

（以上是 `scripts/verify.sh` 在本机 Ubuntu + FFmpeg 9.0.2 下的真实输出；包数、耗时随素材与机器
不同而变化。）

手工验收清单（图形界面）见 [docs/FEATURES.md](docs/FEATURES.md) 末尾。

---

## 8. 低配机器优化

| 目标 | 做法 |
|---|---|
| 启动快 | 零资源文件（图标是矢量绘制，无图片解码）；配置与历史是几 KB 的 JSON；首帧即可显示；`strip` 后的 release 二进制 9.5 MB（含 FFmpeg 链接与 egui） |
| 内存可控 | 解码帧走 `FramePool` 循环复用，UI 侧最多缓存 6 帧，通道 6 帧上限；1080p 峰值约 60–80 MB |
| 播放流畅 | 音频主时钟（帧计数→媒体时间），解码器按音频缓冲背压（>0.75 s 时让出）；无音频文件用时钟限速，避免"以解码速度播放" |
| 少占 CPU | 缩放统一用 `SWS_BILINEAR`；滤镜用 256 项 LUT，参数中性时整链跳过；均衡器关闭时信号直通；锐化用一次拷贝 + 3×3 卷积，只处理内部像素 |
| 抗卡顿 | 帧通道满时丢帧而不是阻塞解码线程；跳转后清空陈旧帧队列；UI 掉帧不影响音频 |

---

## 9. 架构要点

一句话：**一个解码线程 + 一个音频回调 + UI 线程**，三者通过无锁原子量和有界通道通信。

- 解码线程持有 demuxer 与两个解码器，把视频帧塞进容量 6 的同步通道，把音频塞进约 2 秒的
  环形缓冲。
- 音频回调是实时边界：不加锁、不分配，参数变化通过 `try_recv` 在回调里就地应用。
- 音频是主时钟：`media_time = base + played_frames / rate × speed`；无音频时退化为挂钟。
- 暂停状态下跳转，引擎会额外解码一帧"预览帧"，避免画面停在旧帧上。

细节（线程图、时钟模型、背压、内存预算、扩展点）见
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

---

## 10. 已知限制

诚实列出来，避免误期待：

1. **只支持外挂字幕**。容器内嵌的字幕轨（MKV/MP4 里的 text/subtitle stream）尚未解码，
   需要先把字幕抽成同名 `.srt`/`.ass` 放在视频旁边。`--selftest` 会列出自动发现的字幕。
2. **ASS 只实现常用子集**：时间、换行、`\an`、`\pos`、`\fs`、`\1c/\c`、`\b`、`\i`。
   卡拉 OK 计时 `\k`、绘图 `\p`、动画变换 `\t`、特效/矢量图形会被忽略而不是渲染。
3. **硬解帧走显式回读，不是零拷贝**：VA surface / CUDA frame → `av_hwframe_transfer_data`
   到系统内存（NV12/P010）→ swscale 转 RGBA（1080p 约 8.3 MB/帧，4K 约 33 MB/帧）→
   egui/glow 上传纹理。4K30 仅回读与 RGBA 转换就约 1.4 GB/s，老集显可能吃力；
   EGL/dmabuf 零拷贝方案已设计（`docs/ARCHITECTURE.md` §10），但需要真实 GPU 驱动验证。
4. **硬件解码是尽力而为**：按 VA-API → NVDEC（libav 的 CUDA 设备类型）顺序探测；
   Vulkan Video 默认不参与，只有 `ONYX_HW_BACKEND=vulkan` 才尝试。打开失败静默回退软解；
   运行期失败会跳过该后端、以相同位置重建一次软解，回读/转 RGBA 失败也走这条路径。
   本机开发环境无 GPU，硬解路径只做了探测失败与回退路径的实际验证，未在真实显卡上跑通。
5. **AV1 软解默认走原生 dav1d 后端**：运行时 `dlopen` `libdav1d`，没有编译期依赖；
   库缺失、API 版本不符或解码中途失败时自动回退到 FFmpeg 的 `libdav1d` 包装器，
   回退只影响本次会话。可用的诊断开关：
   `ONYX_AV1_BACKEND=ffmpeg` 禁用原生后端；开启硬件解码时 AV1 会自动改用 FFmpeg
   原生 `av1` 解码器（唯一支持 VA-API/CUDA AV1 的路径），探测不到设备则回到 dav1d 包装器；
   `ONYX_AV1_DECODER=ffmpeg|dav1d` 可强制这两条路径之一做二分定位；
   `ONYX_DAV1D_FRAME_DELAY=<n>` 覆盖 dav1d 最大帧延迟
   （0=自动，1=更短的队列与更低延迟、并行度略降，用于延迟/吞吐取舍）；`ONYX_VIDEO_DECODER=<名字>`
   对全部视频流强制指定 libav 解码器名（构建里没有的名字会回退到自动选择）。
6. **截图是当前帧的原始像素**（已应用滤镜，不含字幕与 OSD 叠加）。
7. 默认单窗口：从文件管理器再次打开视频，会交给正在运行的窗口播放（设置里可改为新开窗口）。
   无皮肤/主题切换（深色主题 + 矢量图标），无音频频谱可视化（纯音频文件显示条形动画占位）。
8. 播放器不做转码、不做流媒体（无 http/rtmp），只播放本地文件。
9. **图形界面未在真实桌面环境实机验收**。本工程的开发机是无显示器的服务器（也没有
   `xvfb-run`），所以 `scripts/verify.sh` 的第 4 步会被跳过；解码链路、时钟、DSP、字幕和
   单元测试都是实际跑通的，界面部分只做到了编译通过 + 代码级复核。第一次在有桌面的机器上
   运行时，建议按 [docs/FEATURES.md](docs/FEATURES.md) 末尾的 21 项手工验收清单过一遍。

---

## 11. 素材与许可

| 项目 | 来源 | 许可 |
|---|---|---|
| 图标（播放/暂停/音量/全屏/字幕…） | 本工程 `src/ui/icons.rs`，用 `egui` 的几何图元绘制 | MIT OR Apache-2.0（同本工程） |
| 界面字体 | 系统安装的 Noto Sans CJK（如 `/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc`） | SIL OFL 1.1，**不随本工程分发** |
| egui / eframe / epaint | <https://github.com/emilk/egui> | MIT OR Apache-2.0 |
| FFmpeg（libav*） | <https://ffmpeg.org> | LGPL-2.1+（发行版构建可能启用 GPL 组件），以**动态链接**方式使用系统库 |
| cpal / ringbuf | <https://github.com/RustAudio/cpal> | Apache-2.0 / MIT |
| image | <https://github.com/image-rs/image> | MIT OR Apache-2.0 |
| serde / serde_json / anyhow / log / env_logger / libc | crates.io | MIT OR Apache-2.0 |

工程内**没有任何二进制图片、图标字体或音频素材**，因此没有额外的素材授权需要处理。

本工程自身：MIT OR Apache-2.0（双许可，任选其一）。

---

## 12. 目录结构

```
Cargo.toml            依赖与 release 优化
Cargo.lock            锁定版本（345 个包）
scripts/
  install-deps.sh     各发行版依赖安装
  build.sh            构建
  verify.sh           验证（测试 + 生成素材 + 自检 + 界面冒烟）
docs/
  FEATURES.md         功能对照表与实现边界
  ARCHITECTURE.md     线程/时钟/背压/内存
  HOTKEYS.md          快捷键速查
src/
  main.rs             CLI 与 eframe 启动
  app.rs              状态、动作、事件循环胶水
  config.rs           设置持久化
  instance.rs         单实例转发（再次打开的文件交给已运行窗口）
  hotkeys.rs          可配置快捷键
  playlist.rs         播放列表 + M3U
  history.rs          播放历史/断点
  screenshot.rs       PNG 截图
  formats.rs          扩展名与筛选
  selftest.rs         无界面自检
  media/              demuxer · decoder · backend · hwaccel · engine
  audio/              output · dsp · stretch
  subtitle/           srt · ass
  video/              滤镜链
  ui/                 mod · icons · menu · control_bar · video_view ·
                      playlist_panel · settings_panel · dialog · osd
```