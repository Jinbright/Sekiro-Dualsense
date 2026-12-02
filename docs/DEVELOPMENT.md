# 开发 / Development

## 编译

需要 Rust（MSVC 工具链）和 Visual Studio 2022 生成工具。

```powershell
powershell -ExecutionPolicy Bypass -File build.ps1
```

会编译、跑单元测试，并把成品放进 `dist\`。`link.exe` 有 260 字符路径限制，所以脚本默认把编译目录放在
`%TEMP%\sds-build`；也可以自己设 `CARGO_TARGET_DIR` 到一个短路径。首次编译需要联网下载依赖（`windows`，以及界面用的 `eframe` / `egui`）。

## 结构

| 目录 | 作用 |
|---|---|
| `logger/` | `xinput1_3.dll` 代理：只挂 `fmod_event64.dll` 的三个导出函数（按字节校验，不匹配就不挂），把音效名经本机 UDP 47813 发出去 |
| `probe/` | 伴随程序和诊断工具（同一个程序，`companion.exe serve` 是伴随程序） |
| `ui/` | 调节界面 `Sekiro-Dualsense.exe`（egui）。伴随程序在它自己的线程里跑，界面卡住不影响触感 |
| `selftest/` | 离线自检：在独立进程里加载游戏自己的 FMOD 和我们的 DLL，确认挂钩不改变返回值 |

`probe` 同时是库（`lib.rs`），界面直接用它：`serve::Handle` 启动 / 停止引擎、发试震等命令、取状态；`cfgfile.rs` 改
`companion.cfg` 时只动那一个值（保留注释、手改内容，原子替换，可撤销）；`preset.rs` 预设。

`probe/src` 里：`serve.rs` 主循环、`config.rs` 设置与判据、`audio.rs` 波形合成与 WASAPI 输出、`hid.rs` 手柄
读写、`trigger.rs` / `trigctl.rs` 自适应扳机、`record.rs` 录制游戏声音、`latdiag.rs` 延迟拆分。

## 为什么拆成两个程序

在游戏进程里，Steam 的覆盖层会隐藏手柄，DLL 读不到手柄。所以 DLL 只负责挂 FMOD 和发消息，读手柄、出触觉
都在游戏外的伴随程序里做。

## 常用命令

```
probe info              音频端点和手柄信息
probe feel              离线试几种触感（不用开游戏）
probe energy            加速度计比较各触感强度
probe sweep             扫频，看马达响应
probe latency / latdiag 触觉延迟与拆分
probe replay <日志>     离线检查音效和义手事件，支持游戏日志与伴随程序 session.tsv（不出触感）
probe pulse <事件> <次> 给正在运行的伴随程序发测试事件
probe triggers test|off 试 / 关自适应扳机
probe record / rank     录制并挑选游戏弹刀声（仅供自己使用）
```

## 加一个触感

1. 在 `probe/src/audio.rs` 加一个波形（参考现有写法），并在 `config.rs` 的 `PATTERNS` 登记名字。
2. 在 `probe/src/default.cfg` 加一段 `[effect:...]`，写好 `event`、`pattern`、`strength`。旧用户的设置文件会自动补上
   新的一段，不会改动他们调过的值。
3. `cargo test` 会检查每个触感都有有效波形。

马达响应（加速度计实测，仅约 110 Hz 以下可信）：60–70 Hz 最强，150 Hz 约为峰值的三成，200 Hz 以上很弱，
所以需要"有力"的触感要把主要能量放在低频。

## 延迟

在一台电脑上实测（`probe latdiag`）：从触发到手柄动约 **68–104 ms**，其中约 50 ms 来自手柄本身，其余在
Windows 音频路径里。不同电脑、不同音效软件差异会很大，欢迎补充数据。

## 还没做

- 蓝牙、左右方位、地面材质区分
- 用读内存做更多触感（受击、异常状态、架势等，地址见 [MEMORY.md](MEMORY.md)）
- 自动启动
