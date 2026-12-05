# 快捷键

默认绑定，全部可以在「设置 → 快捷键」里改（点击「修改」后按新键，`Esc` 取消），
也可以直接编辑 `~/.config/onyx/config.json` 的 `"hotkeys": { ... }` —— 值是可读字符串，
例如 `"Ctrl+Shift+O"`、`"Space"`、`"Backspace"`。

| 动作 | 默认键 | 配置文件 id |
|---|---|---|
| 播放 / 暂停 | `Space` | `play_pause` |
| 停止 | `S` | `stop` |
| 后退 5 秒 | `Left` | `seek_back_5` |
| 前进 5 秒 | `Right` | `seek_forward_5` |
| 后退 30 秒 | `Shift+Left` | `seek_back_30` |
| 前进 30 秒 | `Shift+Right` | `seek_forward_30` |
| 音量 + | `Up` | `volume_up` |
| 音量 − | `Down` | `volume_down` |
| 静音 | `M` | `mute` |
| 全屏切换 | `F` | `fullscreen` |
| 打开文件 | `Ctrl+O` | `open_file` |
| 显示/隐藏播放列表 | `L` | `toggle_playlist` |
| 截图 | `Ctrl+S` | `screenshot` |
| 倍速 + | `]` | `speed_up` |
| 倍速 − | `[` | `speed_down` |
| 恢复 1.0 倍速 | `Backspace` | `speed_reset` |
| 下一个 | `Ctrl+Right` | `next_track` |
| 上一个 | `Ctrl+Left` | `prev_track` |
| 切换字幕轨道 | `V` | `subtitle_next` |
| 显示/隐藏字幕 | `C` | `subtitle_toggle` |
| 字幕延后 0.5 秒 | `.` | `subtitle_delay_up` |
| 字幕提前 0.5 秒 | `,` | `subtitle_delay_down` |
| 切换缩放模式 | `Z` | `zoom_cycle` |
| 逐帧前进 | `D` | `frame_step` |
| 开关视频滤镜 | `E` | `toggle_filters` |
| 退出 | `Ctrl+Q` | `quit` |

## 不在绑定系统里的键

| 键 | 行为 |
|---|---|
| `Esc` | 退出全屏（也可用于取消快捷键录制） |
| 鼠标滚轮（画面区） | 音量 ±3% |
| 单击画面 | 播放 / 暂停 |
| 双击画面 | 全屏切换 |
| 拖动进度条 | 跳转（松手生效） |

## 实现说明

- 匹配是**精确修饰键**的：绑定 `O` 时按 `Ctrl+O` 不会触发它，反之亦然。
- 一个按键被两个动作占用时，按 `Action::all()` 的顺序取第一个；界面上不做冲突提示。
- 焦点在文本框（文件浏览器里的文件名输入框）时，快捷键整体让位，避免抢输入。
- 修饰键字符串按 `Ctrl+Alt+Shift+KEY` 的固定顺序生成，解析时不区分大小写。
