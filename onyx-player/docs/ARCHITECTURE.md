# 架构

## 1. 三个执行体

```
┌──────────────────────────────────────────────────────────────────┐
│ UI 线程（winit 事件循环 + egui）                                  │
│   · 每帧：读共享状态 → 画界面 → 发命令                           │
│   · 持有 cpal::Stream（!Send，必须在创建它的线程上 drop）          │
│   · 持有 TextureHandle，把 RGBA 帧上传成 OpenGL 纹理              │
└───────┬───────────────────────────────────────────▲──────────────┘
        │ Command（mpsc::Sender，无界）              │ VideoFrame（sync_channel，容量 6）
        ▼                                           │
┌───────────────────────────────────────────────────┴──────────────┐
│ 解码线程 "onyx-decode"                                            │
│   Demuxer → VideoDecoder ──sws_scale──► RGBA ──┐                  │
│            → AudioDecoder ──swr_convert──► f32 ┴─► AudioHandle     │
│   · 唯一的 libav 使用方，所有 *mut 只在这一层                     │
│   · 按音频环形缓冲背压，避免无限解码                              │
└───────┬───────────────────────────────────────────▲──────────────┘
        │ push_slice(f32 立体声)                     │ played / running / reset（原子）
        ▼                                           │
┌───────────────────────────────────────────────────┴──────────────┐
│ 音频回调（cpal/ALSA 实时线程）                                    │
│   环形缓冲 → 均衡器 → 平滑增益 → 设备格式                         │
│   · 不分配、不加锁、不 sleep；参数用 try_recv 就地应用             │
└──────────────────────────────────────────────────────────────────┘
```

为什么只有一条解码线程：低配机器上开多线程解码（slice 线程除外）收益很小，却要付出帧
重排和额外缓冲的代价。帧级/切片级并行交给 FFmpeg 内部的 `thread_count` + `FF_THREAD_FRAME`。

## 2. 时钟模型

**音频为主时钟。** 回调每消费一个立体声帧就把 `played` 加一，媒体时间由它换算：

```
media_us = clock_base_us + (played - anchor_played) / sample_rate × speed × 1e6
```

- `clock_base_us` 在播放、跳转、变速时重新锚定；
- `anchor_played` 是锚定瞬间的 `played` 快照；
- `speed` 是当前倍速（SOLA 已经按该倍率拉伸过样本，所以时间轴要乘回去）；
- 没有音频流的文件退化为挂钟：`clock_base_us + elapsed × speed`，并由
  `pump()` 里的"解码器领先超过 250 ms 就等待"来限速。

暂停时 `paused_at_us` 固定返回值，界面不会因为回调停止计数而跳变。

**时间戳归一化**：所有流以容器 `AVFormatContext.start_time`（微秒）为基准归一化——视频帧
PTS、JIT 判据和 seek 目标都做相应加减，使媒体时间从 0 开始。音频时钟本身按已播放帧数从 0
计数，天然与之一致。这样首帧 PTS 很大（MPEG-TS 常见几秒到几十秒）的文件不会出现开播
延迟或拖动进度条位置错位；各流之间原本的起始差（例如视频比音频晚 85ms）会被保留。

> **易错点（已踩过）**：`played` / `running` / `reset` 必须是**同一组** `Arc<Atomic*>`。
> 回调由 `AudioSink::open()` 创建、解码线程由 `spawn()` 创建，如果把两边各自 `Arc::new()`
> 一份，编译器不会报错，但 `played` 永远停在 0 —— 表现就是"能出声、能解码，进度条和画面
> 却不动"。因此 UI 先建 `Shared`，再用 `Shared::audio_clock()` 把这三个原子的克隆交给
> `AudioSink::open(rate, ring_ms, clock)`；`engine` 与 `app` 之间不另建。

## 3. 背压与丢帧

三处限制，任何一处都不会无界增长：

| 位置 | 上限 | 满了以后 |
|---|---|---|
| 音频环形缓冲 | 约 2 s（`ring_ms=2000`） | 解码线程在 `audio_backpressure()` 处让出 4 ms（阈值 0.75 s） |
| 视频帧通道 | 6 帧 | `try_send` 失败 → 归还帧池 + 计一次 `FrameDropped`，不阻塞解码 |
| 引擎内部待发队列 | 12 帧（降到 6） | 丢弃最旧的帧并计数，防止 UI 长时间卡住 |

UI 侧再压一层：最多保留 6 帧待显示帧，超过就归还帧池。1080p 下每帧 8.3 MB，
整条链路峰值约 60–80 MB。

**视频即时解码（JIT）**：解复用和音频解码仍按音频缓冲预读，但视频包只以压缩形式
（`OwnedPacket`）排队，直到播放头进入 `VIDEO_LEAD_US`（40 ms）范围才送进解码器。
这样解码出的视频帧始终贴着时钟，UI 队列不会大面积超前——这正是 `present()` 能按
“帧时间戳到达才显示”正常推进的前提；同时解码帧从原来的十几帧降到 2–4 帧，内存更低。

## 4. 一次跳转发生了什么

1. UI 发 `Command::Seek(us)`，本地把 `position_us` 直接改成目标值（进度条立刻响应）。
2. 引擎 `av_seek_frame(AVSEEK_FLAG_BACKWARD)` → `avformat_flush` → 两个解码器 `flush`。
3. `audio_reset` 代数 +1（`AudioHandle::request_flush()`）；音频回调发现代数变化，把环形
   缓冲里的旧样本全部丢掉，避免"跳转后还听到 0.2 秒旧声音"。同时 `flush_stretch()` 清掉
   变速器的历史窗口，否则下一块会混入跳转前的样本。
4. `played` 清零并重新锚定；UI 清空自己的帧队列。
5. 若当时是**暂停**状态，引擎额外调用 `decode_preview()`：最多解 48 个包，直到出一帧
   并推给 UI —— 这样暂停拖动进度条时画面也会跟着跳，而不是停在旧帧。

## 5. 打开一个文件的顺序

```
Demuxer::open          avformat_open_input + avformat_find_stream_info
  ├─ VideoDecoder::open(par, tb, hw?, threads)
  │     ├─ 参数拷进 AVCodecContext（parameters_to_context）
  │     ├─ thread_count / thread_type（帧级并行）
  │     ├─ 硬件解码：av_hwdevice_ctx_create → hw_device_ctx + get_format 回调
  │     └─ avcodec_open2；失败 → 释放、按软解重开
  └─ AudioDecoder::open(par, out_rate, threads)
        swr_alloc_set_opts2(→ 立体声 f32) + swr_init
```

视频流若带 Display Matrix（手机竖拍常见），打开时读取并保存旋转角度；解码帧在
`sws_scale` 之后按 90°/180°/270° 旋转，输出宽高随之交换，UI 据此按竖屏比例排版，
媒体信息里的分辨率也按显示方向报告。

硬解只在打开时可选，所以界面上切换开关会以相同位置重开文件（`reopen_with_hw`）。

## 6. 内存与启动时间

- 无 `include_bytes!` 资源，无图片解码，无字体文件随包分发（用系统 CJK 字体）。
- 配置与历史都是几 KB JSON，启动时同步读；历史上限 500 条，超出按时间淘汰。
- 帧缓冲走 `FramePool`：池里保留 8 个 `Vec<u8>`，解码 → UI → 归还，稳态零分配。
- 纹理复用同一个 `TextureHandle`，用 `set()` 更新而不是每帧 `load_texture`。
- `SWS_BILINEAR` 缩放的代价约为 `SWS_BICUBIC` 的 1/3，1080p→窗口尺寸在低端 CPU 上
  单帧 1–3 ms。

## 7. 线程安全的边界

- `Demuxer` / `VideoDecoder` / `AudioDecoder` 都是 `unsafe impl Send`，并且**只有**解码
  线程能碰到它们；`PlayerHandle` 只暴露 `send()` / `try_frame()` / 共享原子量。
- `AudioHandle` 同理（`Send`，但只在解码线程用）；`AudioControl` 是 `Clone + Send`，
  通过 mpsc 把参数送进回调。
- 画面滤镜在 UI 线程的 `app.rs::upload()` 里直接读取 `settings.filters` 逐帧应用，
  解码线程只产出 RGBA 帧，因此不存在跨线程锁或共享可变状态。

## 8. 扩展点

| 想做的事 | 改哪里 |
|---|---|
| 增加一种滤镜 | `config::VideoFilters` 加字段 → `video/mod.rs::build_lut` 或新 pass |
| 增加一段均衡器频点 | `config::EQ_BANDS` 与 `audio/dsp.rs::Equalizer`（两者长度必须一致） |
| 换音频后端（JACK/PipeWire 原生） | `audio/output.rs`，其余模块不感知 |
| 支持内嵌字幕 | `media/decoder.rs` 里给 subtitle stream 加解码分支，产出 `Vec<Cue>` 后交给 `subtitle::Track` |
| 支持 GPU 侧 YUV 渲染 | `ui/video_view.rs` 换成自定义 `CallbackTrait`，解码侧改输出 NV12 |
| 增加快捷键动作 | `hotkeys::Action`（id/label/all 三处）+ `app::perform` 一个分支 |

## 9. 模块依赖方向

```
main → app → { media, audio, subtitle, video, ui, config, playlist, history }
ui   → app（只调用方法，不反向持有状态）
media/audio/subtitle/video 之间互不依赖，全部通过 app 协调
```

`ui` 依赖 `app` 是为了让面板代码保持"读状态 + 调动作"的直白形态；`app` 依赖 `ui` 只
存在于组装界面（`impl eframe::App`）那一段，两边不会形成循环初始化。

## 10. 硬解与渲染互操作

当前链路是**显式拷贝**，不是零拷贝：

```
demux → libavcodec(VA-API/NVDEC) → AVFrame(GPU) → av_hwframe_transfer_data
      → AVFrame(NV12/P010, 系统内存) → swscale RGBA → FramePool → mpsc → egui/glow 纹理上传
```

VA-API 解码输出 `VASurfaceID`（NV12/P010），NVDEC 经 CUDA 输出设备内存；两者都由
`av_hwframe_transfer_data` 回读。这里刻意使用 libav 的设备路径，而不是接入
oxideav-vaapi / oxideav-nvidia / vacc：这几个桥接层都自带比特流解析和整帧解码语义
（oxideav-h264 仅 IDR，vacc 不传 PTS 且 Vulkan 后端整流缓冲），接入会替换现有解封装与
时间戳链路；而且它们最终也只做 CPU 回读，并不提供 EGL/GL 互操作。每帧数据量：1080p NV12 约 3.1 MB + RGBA 8.3 MB；
4K 约 12.4 MB + 33 MB。4K30 仅回读与转换约 1.4 GB/s，尚未计解码器写入与纹理上传。

VA-API + EGL/GL 零拷贝方案（优先，需真实驱动验证）：

1. `vaExportSurfaceHandle(..., VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2, ...)` 取得 dmabuf
   fd 与 DRM modifier；
2. 用 `EGL_EXT_image_dma_buf_import` + `EGL_KHR_image_base` 为 Y/UV 平面各建一个
   `EGLImage`；
3. `glEGLImageTargetTexture2DOES` 绑定为 R8 / RG8 纹理；
4. 片元着色器按 BT.601/BT.709、limited/full 做 YUV→RGB；
5. 用 `eframe::Frame::register_native_glow_texture` 注册 GL 纹理，或通过
   `egui::PaintCallback` + `egui_glow::CallbackFn` 自绘 YUV→RGB quad，接入现有 UI。

约束：解码与渲染必须落在同一 GPU/渲染节点；驱动需支持 dmabuf import 与 modifier；任何一步
失败都退回当前拷贝链路。NVDEC 的 CUDA-GL interop（`cuGraphicsGLRegisterImage` +
`cuMemcpy2D`）只是把回读搬到 GPU 侧，仍有 GPU 拷贝，不应称为零拷贝。Vulkan Video 需要
VkImage external memory 导入 GL 或改用 Vulkan 渲染，列为后续可选项。
