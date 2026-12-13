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

源码仓库的 Windows 工作流先构建标准游玩包并运行工作区测试，再用 `./tools/check-play.ps1` 直接核对 ZIP 中的六个文件并输出 SHA-256，最后单独测试 `logger` 的 `memlog` 功能。它不上传发布包，也不需要游戏、手柄或历史日志。可传 `-Archive` 检查指定 ZIP。

## 结构

| 目录 | 作用 |
|---|---|
| `logger/` | `xinput1_3.dll` 代理。校验后挂接 `fmod_event64.dll` 的三个导出函数，在支持的游戏版本上只读内存，经本机 UDP 47813 发送音效和动作标记。 |
| `probe/` | 伴随程序和诊断工具（同一个程序，`companion.exe serve` 是伴随程序） |
| `ui/` | 调节界面 `Sekiro-Dualsense.exe`（egui）。伴随程序在它自己的线程里跑，界面卡住不影响触感 |
| `selftest/` | 离线自检：在独立进程里加载游戏自己的 FMOD 和我们的 DLL，确认挂钩不改变返回值 |

`probe` 同时是库（`lib.rs`），界面直接用它：`serve::Handle` 启动 / 停止引擎、发试震等命令、取状态；`cfgfile.rs` 改
`companion.cfg` 时只动那一个值（保留注释、手改内容，原子替换，可撤销）；`preset.rs` 预设。

`probe/src/serve.rs` 负责主循环与设备适配。`serve/decision.rs` 是实时和离线共用的判定与调度入口，使用输入的时钟频率。`serve/replay.rs` 解析日志，`serve/replay/comparison.rs` 核对播放记录，`serve/regression.rs` 提供合成回归用例。新增判据写在共用路径，禁止单独在回放里补一套条件。

`probe/src/config.rs` 管理设置，`audio.rs` 负责波形与 WASAPI，`hid.rs` 读写手柄，`trigger.rs` 和 `trigctl.rs` 控制自适应扳机，`record.rs` 与 `latdiag.rs` 用于录制和延迟分析。

从 0.5.7 起，启动补齐新配置段前先将旧文件完整保存到同目录的 `companion.cfg.bak`，再以临时文件原子替换。只有发生迁移时才更新该备份，普通调节不会覆盖它。备份失败时保留旧配置。要恢复时，先退出程序并另存当前配置，再将备份复制为 `companion.cfg`。下次启动仍会补齐缺失段。预设和录音不在此备份内。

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

### 游戏端日志

自 0.5.7 起，标准 DLL 默认不写详细事件日志。独立线程在内存里保留最近 256 条记录。诊断队列满时舍弃诊断行，音效转发不等待文件写入。日志缺行时先检查丢弃提示。

- 临时取样时，游戏运行期间在 DLL 同目录新建空文件 `sekiro_probe.dump` 或更新它的修改时间。线程约每秒检查一次，在同目录写入或覆盖 `sekiro_probe_recent.tsv`。重复取样前另存上一份。启动前已存在的请求文件不会自动触发导出。
- 需要连续记录时，启动游戏前在同目录创建空文件 `sekiro_probe.enable`，或为游戏进程设置 `SDS_EVENT_LOG=1`。每次启动重新写入 `sekiro_probe.tsv`，上限 16 MiB。结束后移除开关文件或环境变量。自检和 `memlog` 构建自动开启这份日志。
- 文件夹不可写时仍会转发事件。诊断文件上限只适用于这份 DLL 事件日志。伴随程序会话、播放追踪和专用内存采样分别控制，长时间采样前留意剩余空间。

### 伴随程序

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

### 离线回放和逐事件差异

在开发包目录下可运行以下命令。第一条只需会话日志，第二条使用同局的原配置和播放记录。

```powershell
./probe.exe replay session.tsv
./probe.exe replay session.tsv --config companion.cfg --compare playback.tsv
```

`--config` 只读取指定配置，不会升级或改写它。省略时使用程序旁的配置，文件不存在时使用内置默认值。对 `session.tsv`，回放按记录顺序读取 `BTN`，
用十字键上的按下沿判定 `needs_button = up`。默认通用规则的按键窗口为 600 ms。
`item` 行把相邻的按键、道具起手和对应音效放在一起，分别列出通用规则（`generic`）和专用规则（`specific`）的结果与时间。
`selected` 表示按当前配置入选，`recorded` 是原日志记录的入选标签。`suppressed` 表示已识别起手，通用规则让位给专用规则。
`no-release-cue` 表示该次起手没有匹配到预期的释放音效，
`insufficient-input` 表示缺少可用的 `BTN` 记录。回放也使用记录的按键沿区分普通动作和冲刺跳跃。

`--compare` 需要同局的 `session.tsv` 和 `playback.tsv`。按原事件名和接收时刻配对，同名同刻按出现顺序消费。时间轴使用记录的判定和调度时刻，重新计算分流、规则、优先级、握把及派发结果。它可以复核在这些时刻的决策，不能独立测出硬件起震延迟。日志没有匹配事件或时钟频率不同时报错。

| 输出 | 读法 |
|---|---|
| `decision` / `output` / `plan` | 同一事件编号下的分流与判定、派发与波形、增益与优先级及计划时长差异。先列实机记录，再列回放值 |
| `replaces` | 计划接替的事件编号，0 表示该层当时空闲。神隐放风与主通道分开记录 |
| `audio` | 实机记录的中断、取走前覆盖或缓冲错误。正常的锈丸挥刀接触也可以出现中断 |
| `matched` / `changed` | 成功配对的条数与其中有变化的事件数。新增或减少的选中、顺序变化另列 |
| `session-only` / `trace-only` / `incomplete` | 仅一侧出现或选中后缺派发记录的条目。另查缺按键、缺设备状态、估算时间和丢条提示 |

普通会话中的 `S` 行已经按处理顺序写入，延迟的道具音效保留原接收时刻。回放不会再次排队。雾鸦位移和火焰沿用已生成的 `A` 行，缺摇杆采样的旧记录无法独立判断移动方向。仅有会话时无法还原线程调度抖动，通用道具等待时间按 55 ms 估算。0.5.6 的播放追踪缺少 `plan`，只能估算开始时刻，不能验证当时的增益、优先级、精确占用时长及接替关系。单份配置也无法重建游玩途中的多次设置修改。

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
