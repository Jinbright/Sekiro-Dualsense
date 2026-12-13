# 开发 / Development

开始工作前先看[后续开发指南](DEVELOPMENT_GUIDE.md)的当前阶段、版本范围和验收要求。本文说明实现与操作，提交前对照[贡献规范](../CONTRIBUTING.md#合入前检查)。

## 编译

需要 Rust（MSVC 工具链）和 Visual Studio 2022 生成工具。

普通游玩目录使用 `powershell -ExecutionPolicy Bypass -File build.ps1 -Play` 生成，输出到 `dist-play`。开发和录音工具包使用下方命令，输出到 `dist`。

```powershell
powershell -ExecutionPolicy Bypass -File build.ps1
```

会编译、跑单元测试，并把成品放进 `dist\`。`link.exe` 有 260 字符路径限制，所以脚本默认把编译目录放在
`%TEMP%\sds-build`；也可以自己设 `CARGO_TARGET_DIR` 到一个短路径。首次编译需要联网下载依赖（`windows`，以及界面用的 `eframe` / `egui`）。

两种构建在仓库根目录生成不同的 ZIP。默认构建生成开发包 `sekiro-dualsense-<版本>-win64.zip`。公开发布使用 `-Play` 生成的 `sekiro-dualsense-<版本>-play-win64.zip`，只含 `Sekiro-Dualsense.exe`、`game/xinput1_3.dll`、游玩说明 `README.md`、`LICENSE`、`THIRD_PARTY_NOTICES.md` 和 `THIRD_PARTY_LICENSES.txt`。

## 结构

| 目录 | 作用 |
|---|---|
| `logger/` | `xinput1_3.dll` 代理。校验后挂接 `fmod_event64.dll` 的三个导出函数，在支持的游戏版本上只读内存，经本机 UDP 47813 发送音效和动作标记。 |
| `probe/` | 伴随程序和诊断工具（同一个程序，`companion.exe serve` 是伴随程序） |
| `ui/` | 调节界面 `Sekiro-Dualsense.exe`（egui）。伴随程序在它自己的线程里跑，界面卡住不影响触感 |
| `selftest/` | 离线自检：在独立进程里加载游戏自己的 FMOD 和我们的 DLL，确认挂钩不改变返回值 |

`probe` 同时是库（`lib.rs`），界面直接用它：`serve::Handle` 启动 / 停止引擎、发试震等命令、取状态；`cfgfile.rs` 改
`companion.cfg` 时只动那一个值（保留注释、手改内容，原子替换，可撤销）；`preset.rs` 预设。

`probe/src` 里：`serve.rs` 主循环、`config.rs` 设置与判据、`audio.rs` 波形合成与 WASAPI 输出、`hid.rs` 手柄
读写、`trigger.rs` / `trigctl.rs` 自适应扳机、`record.rs` 录制游戏声音、`latdiag.rs` 延迟拆分。

## 为什么拆成两个程序

早期实测中，游戏进程内无法枚举到 DualSense。DLL 负责读取游戏事件，伴随程序在游戏进程外读手柄，并负责输出触觉和扳机反馈。

## 常用命令

```
probe info              音频端点和手柄信息
probe feel              离线试几种触感（不用开游戏）
probe energy            加速度计比较各触感强度
probe sweep             扫频，看马达响应
probe latency / latdiag 触觉延迟与拆分
probe replay <日志>     离线检查战斗、义手和快捷道具判定，支持游戏日志与伴随程序 session.tsv（不出触感）
probe pulse <事件> <次> 给正在运行的伴随程序发测试事件
probe triggers test|off 试 / 关自适应扳机
probe record / rank     录制并挑选游戏弹刀声（仅供自己使用）
```

## 采样与验证

需要会话日志时使用 `Sekiro-Dualsense.exe --log-session`，会在程序旁生成 `session.tsv`。它记录游戏音效、动作标记、装备状态、手柄按键变化和玩家攻击接触变化。对照[事件表](EVENTS.md)查找触发条件。当前基线与待补场景见[后续验证](TESTING.md)。
伴随程序捕获的 Rust 异常会写入程序旁的 `crash.log`。该文件可能含有本机路径，应留在本地。

需要对照底层动画或接触标记时，可用短 `CARGO_TARGET_DIR` 构建诊断 DLL：

```powershell
$env:CARGO_TARGET_DIR = Join-Path $env:TEMP 'sds-memlog'
cargo build --locked --release -p logger --features memlog
```

临时使用诊断 DLL 后，游戏目录每次启动会生成一份 `sekiro_mem_<时间>.tsv`。用日志头的 QPC 起点与 `session.tsv` 对齐。诊断 DLL、实机日志、录音和个人配置应留在本地。

脚步采样的 `STEP_PHASE` 行记录脚步音效发生时间、采样相对音效的延迟（毫秒）和动画环快照（从新到旧，`动画编号@进度秒数`）。标准 DLL 在脚步日志附上 `foot=L`、`foot=R` 或 `foot=?`，伴随程序的播放记录用波形编号区分左右握把。相位表根据本机角色的动画事件和脚骨轨迹校验。

测试握把播放时，在启动伴随程序的进程环境中设置 `SDS_PLAYBACK_TRACE=1`。伴随程序会在会话日志旁写入 `playback.tsv`，按事件编号记录匹配结果、派发、取走、提交缓冲、波形结束或被覆盖。用 `event_qpc` 对照游戏日志，用 `received_qpc` 对照会话日志。`submitted` 表示音频缓冲已成功提交，实际震感通过手柄试玩确认。音频线程只传递有界诊断消息，日志由伴随程序线程写入。

`probe replay` 以程序旁的 `companion.cfg` 重新匹配日志。对 `session.tsv`，它按记录顺序读取 `BTN`，
用十字键上的按下沿判定 `needs_button = up`。默认通用规则的按键窗口为 600 ms。
`item` 行把相邻的按键、道具起手和对应音效放在一起，分别列出通用规则（`generic`）和专用规则（`specific`）的结果与时间。
`selected` 表示按当前配置入选，`recorded` 是原日志记录的入选标签。`suppressed` 表示已识别起手，通用规则让位给专用规则。
`no-release-cue` 表示该次起手没有匹配到预期的释放音效，
`insufficient-input` 表示缺少可用的 `BTN` 记录。回放也使用记录的按键沿区分普通动作和冲刺跳跃。实时播放优先级与物理手感仍需实机确认。

战斗回放也读取 `C` 行。`edge` 表示玩家攻击接触位的新变化，`ready` 表示采样仍有效，`reset` 和 `off` 表示重置和结束采样。傀儡术施放后的归属判断在实时和回放中使用同一套配对规则。旧日志缺少 `C` 行时沿用挥刀音效和按键推断。

DLL 转发和 FMOD 挂钩可另用离线自检：

```powershell
cargo run --locked --release -p selftest -- "C:\Games\Sekiro" (Resolve-Path .\dist\game\xinput1_3.dll)
```

将示例游戏路径换成实际路径。自检会在测试 DLL 旁写入 `sekiro_probe.tsv`。

## 加一个触感

1. 在 `probe/src/audio.rs` 加一个波形（参考现有写法），并在 `config.rs` 的 `PATTERNS` 登记名字。
2. 在 `probe/src/default.cfg` 加一段 `[effect:...]`，写好 `event`、`pattern`、`strength`。旧用户的设置文件会自动补上
   新的一段，不会改动他们调过的值。
3. 在 `ui/src/names.rs` 登记波形的显示名和反馈的页面。忍义手反馈要加入对应的 `TOOL_FAMILIES` 条目。
4. 运行 `cargo test --locked --release --workspace`。修改诊断采样时再运行 `cargo test --locked -p logger --features memlog`。

马达响应（加速度计实测，仅约 110 Hz 以下可信）：60–70 Hz 最强，150 Hz 约为峰值的三成，200 Hz 以上很弱，
所以需要"有力"的触感要把主要能量放在低频。

## 延迟

同一台电脑的两次 `probe latdiag` 采样，从触发到手柄产生可测震动约为 **68 ms** 和 **104 ms**，其中手柄侧约 50 ms。两次采样之间有多项环境变化，差异的具体成因未单独验证。

## 继续开发

[后续开发指南](DEVELOPMENT_GUIDE.md)维护版本顺序与边界。[测试记录](TESTING.md)维护回归对照与待补样本。[内存调研](MEMORY.md)中的候选地址经验证后才能用于正式判据。
