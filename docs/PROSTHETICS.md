# 忍义手对照 / Prosthetic tools

编号就是 `EquipParamWeapon` 的行号，程序从内存读到的"当前忍义手"就是它（见 [MEMORY.md](MEMORY.md)）。
编号前两位是类别（70–79），百位区分强化型号。

0.3.0 的工具页按十个忍义手家族组织。共用波形的型号沿用同一个强度滑块，独立动作可分别调整。

| 家族 | 当前反馈 |
|---|---|
| 手里剑 | 起手、射出、点按命中。三种旋转型共用蓄力射出和旋转命中。幻影苦无有蓄力射出及点按、蓄力两种追击，金钱镖有蓄力撒镖。 |
| 爆竹 | 四种型号各自在炸响时起震，可分别调节。 |
| 吹火筒 | 喷射与命中，三个强化型号共用强化喷射。 |
| 机关斧 | 挥斧、撞击与强化型号旋砍。火镰式和琉璃斧各有爆炸反馈。 |
| 雾鸦 | 全系闪现、站定起跳及路径位移，神羽另外有火焰反馈。 |
| 锈丸 | 全系挥刀、接触和重末刀，强化型号的切换斩及后续连段也使用这套波形。 |
| 机关伞 | 全系在伞面完全撑开时起震。 |
| 神隐 | 聚风、放风及转身，覆盖可重复放风的型号。 |
| 机关长枪 | 突刺、刺中与回拉，突刺式和螺旋号有蓄力突进，回旋式和火舌有独立横扫。 |
| 口哨 | 基础吹响，回声口哨及爱哭鬼各有点按和长按回声。 |

## 编号与名字

| 编号 | 中文 | 日文 | 英文 |
|---|---|---|---|
| 70000 | 手里剑 | 手裏剣 | Loaded Shuriken |
| 70100 | 陀螺手里剑 | 独楽手裏剣 | Spinning Shuriken |
| 70200 | 刺穿陀螺 | 貫き独楽 | Gouging Top |
| 70300 | 幻影苦无 | まぼろしクナイ | Phantom Kunai |
| 70400 | 金钱镖 | 銭つぶて | Sen Throw |
| 70500 | 琉璃手里剑 | 瑠璃の手裏剣 | Lazulite Shuriken |
| 71000 | 爆竹 | 爆竹 | Shinobi Firecracker |
| 71100 | 弹簧式爆竹 | 爆竹・バネ式 | Spring-load Firecracker |
| 71200 | 长效火花 | 長火花 | Long Spark |
| 71300 | 紫烟火花 | 紫煙火花 | Purple Fume Spark |
| 72000 | 吹火筒 | 火吹き筒 | Flame Vent |
| 72100 | 弹簧式吹火筒 | 火吹き筒・バネ式 | Spring-load Flame Vent |
| 72200 | 气长吹火筒 | 息長の火吹き筒 | Okinaga's Flame Vent |
| 72300 | 琉璃之净火 | 瑠璃の浄火 | Lazulite Sacred Flame |
| 73000 | 机关斧 | 仕込み斧 | Loaded Axe |
| 73100 | 弹簧式机关斧 | 仕込み斧・バネ式 | Spring-load Axe |
| 73200 | 火镰式机关斧 | 仕込み斧・火打ち式 | Sparking Axe |
| 73300 | 琉璃斧 | 瑠璃の斧 | Lazulite Axe |
| 74000 | 雾鸦 | 霧がらす | Mist Raven |
| 74100 | 老羽雾鸦 | 老い羽の霧がらす | Aged Feather Mist Raven |
| 74200 | 神羽雾鸦 | ぬし羽の霧がらす | Great Feather Mist Raven |
| 75000 | 锈丸 | 錆び丸 | Sabimaru |
| 75100 | 表里锈丸 | 錆び丸・表裏 | Improved Sabimaru |
| 75200 | 穿刺锈丸 | 貫きの錆び丸 | Piercing Sabimaru |
| 75300 | 琉璃锈丸 | 瑠璃の錆び丸 | Lazulite Sabimaru |
| 76000 | 机关伞 | 仕込み傘 | Loaded Umbrella |
| 76100 | 磁铁轴机关伞 | 仕込み傘・磁鉄軸 | Loaded Umbrella - Magnet |
| 76200 | 朱雀红莲伞 | 朱雀の紅蓮傘 | Suzaku's Lotus Umbrella |
| 76300 | 凤凰紫青伞 | 鳳凰の紫紺傘 | Phoenix's Lilac Umbrella |
| 77000 | 神隐 | 神隠し | Divine Abduction |
| 77100 | 二度神隐 | 二神隠し | Double Divine Abduction |
| 77200 | 捐赠簿 | 御寄進回し | Golden Vortex |
| 78000 | 机关长枪 | 仕込み槍 | Loaded Spear |
| 78100 | 突刺式机关长枪 | 仕込み槍・突式 | Loaded Spear Thrust Type |
| 78200 | 回旋式机关长枪 | 仕込み槍・回転式 | Loaded Spear Cleave Type |
| 78300 | 螺旋号 | 螺旋号 | Spiral Spear |
| 78400 | 火舌 | 火走り | Leaping Flame |
| 79000 | 口哨 | 指笛 | Finger Whistle |
| 79100 | 回声口哨 | 山びこ | Mountain Echo |
| 79200 | 爱哭鬼 | 泣き虫 | Malcontent |

编号与英文名来自 [SekiroTool](https://github.com/borgCode/SekiroTool)（1896497），与
[Paramdex](https://github.com/soulsmods/Paramdex) 的开发用名（如 71200 = 爆竹LV3-A 炸裂時間延長）逐个对得上。
中日文名来自 [GameGene 图鉴](https://gamegene.cn/wiki/248)，按日文名和功能对应到编号；
不同攻略的中文译名略有出入（如"穿刺陀螺 / 刺穿陀螺"），**还没和游戏里的文字逐个核对**。

## 强化型号的动作差异

下表依据游戏内技能与装备说明的转录整理，记录需要单独核对的触觉时刻。动作说明用于确定采样内容，实际触发信号以实机日志为准。

| 家族 | 游戏内说明的动作差异 | 触觉适配时要核对 |
|---|---|---|
| 手里剑 | 陀螺手里剑、刺穿陀螺和琉璃手里剑长按可发射旋转手里剑。幻影苦无长按会放出更多幻影蝶，金钱镖长按会撒出大量钱币。 | 分开确认点按射出、蓄力射出和幻影蝶追击。先验证苦无和金钱镖是否沿用手里剑的射出信号。 [装备说明](https://github.com/xuhangc/Sekiro-Document/blob/main/Prosthetic_Tools/Loaded%20Shuriken.md) |
| 爆竹 | 弹簧式爆竹可蓄力向四周撒火药。长效火花延长闪光。紫烟火花点按或蓄力时的爆炸都会延后。 | 分别采样撒出与炸响，测试延迟型时以实际爆炸作为主要反馈。 [装备说明](https://github.com/xuhangc/Sekiro-Document/blob/main/Prosthetic_Tools/Shinobi%20Firecracker.md) |
| 吹火筒 | 弹簧式吹火筒可蓄力喷出一记重火爆。气长吹火筒和琉璃之净火另有持续喷射。 | 分开确认短喷、蓄力喷射和持续喷射的开始及结束。持续段先记录实际长短。 [装备说明](https://github.com/xuhangc/Sekiro-Document/blob/main/Prosthetic_Tools/Flame%20Vent.md) |
| 机关斧 | 弹簧式机关斧可旋砍。火镰式机关斧增加火焰效果，琉璃斧下劈会产生能驱散幻影的震荡。这些型号的旋砍还可在动作中追加。 | 逐段采样下劈、旋砍和追加旋砍，核对火焰或震荡是否另有可用信号。 [装备说明](https://github.com/xuhangc/Sekiro-Document/blob/main/Prosthetic_Tools/Loaded%20Axe.md) |
| 雾鸦 | 老羽雾鸦和神羽雾鸦可在已经受击后发动。神羽雾鸦移动路径上还会留下燃烧的羽毛。 | 核对受击后的闪现是否走基础版信号。确认火焰何时出现，再决定是否单独加震动。 [装备说明](https://github.com/xuhangc/Sekiro-Document/blob/main/Prosthetic_Tools/Mist%20Raven.md) |
| 锈丸 | 表里锈丸、穿刺锈丸和琉璃锈丸能在连段中用剑攻击切换招式。穿刺锈丸可以隔着防御造成伤害，琉璃锈丸挥刀会产生毒雾。 | 采样原连段、切换后连段和接触。两条连段各自核对末刀，毒雾持续伤害与挥刀接触分开。 [装备说明](https://github.com/xuhangc/Sekiro-Document/blob/main/Prosthetic_Tools/Sabimaru.md) |
| 机关伞 | 磁铁轴机关伞、朱雀红莲伞和凤凰紫青伞可在撑伞中旋伞弹开攻击。朱雀与凤凰另有针对火焰及怨灵攻击的防护。 | 先把完全撑开、撑伞中旋转和成功弹开区分。后两种伞的特殊防护先核对是否存在独立反馈时刻。 [装备说明](https://github.com/xuhangc/Sekiro-Document/blob/main/Prosthetic_Tools/Loaded%20Umbrella.md) |
| 神隐 | 二度神隐与捐赠簿都能聚风一次、放风两次。捐赠簿还能让被转身的敌人掉落财物。 | 两次放风各自判定。捐赠簿两次放风已实机通过。 [装备说明](https://github.com/xuhangc/Sekiro-Document/blob/main/Prosthetic_Tools/Divine%20Abduction.md) |
| 机关长枪 | 突刺式长按冲刺突进，螺旋号有螺旋突刺和螺旋冲刺，回旋式长按横扫，火舌长按火焰横扫。回拉仍是独立动作。 | 分开记录点按、长按突进、长按横扫和回拉。火舌的点按与横扫已在离线回放中分别识别。 [装备说明](https://github.com/xuhangc/Sekiro-Document/blob/main/Prosthetic_Tools/Loaded%20Spear.md) |
| 口哨 | 回声口哨和爱哭鬼长按可以延后口哨声。爱哭鬼还会让部分怨灵类敌人露出破绽。 | 延迟吹哨仍以实际哨声触发震动。单独核对怨灵受影响的时刻。 [装备说明](https://github.com/xuhangc/Sekiro-Document/blob/main/Prosthetic_Tools/Finger%20Whistle.md) |

## 什么时候触发

**通用判据：** 当前忍义手已知，且纸人减少了它的消耗量。不用知道音效编号，任何忍义手都适用。
要排除同样消耗纸人的流派招式，并考虑读内存有几毫秒到一帧的延迟。

从按下到扣纸人的帧数（60 帧/秒），来自 RustSekiro 在模拟器里跑原版代码的记录，**没有在真机上测过**：

| 忍义手 | 扣纸人 | 数量 | | 忍义手 | 扣纸人 | 数量 |
|---|---|---|---|---|---|---|
| 手里剑 | 24 | 1 | | 机关伞 | 1 | 1 |
| 爆竹 | 24 | 2 | | 神隐 | 30 | 3 |
| 吹火筒 | 48 | 3 | | 机关长枪 | 48 | 1 |
| 机关斧 | 74 | 2 | | 口哨 | 72 | 3 |
| 锈丸 | 32 | 1 | | | | |

## 已有日志里的音效

从以前几局的日志里按"按下 R2 且扣了纸人"提取，时间从按下算起（毫秒，中位数）。

| 忍义手 | 次数 | 先出现 | 主要时刻 | 把握 |
|---|---|---|---|---|
| 手里剑 70000 | 26 | `c000004042` 49 | `c228004001` 364 | 高，已在用 |
| 长效火花 71200 | 7 | `c000006500` 88（不专属） | `s000300001` 591，7/7；`c800000000` 1075，7/7 | 中，所有日志里两者都只有 11 次 |
| 捐赠簿 77200 | 10 | `s000300196` 165、`c000004046` 178，各 10/10 | `s000300190` 549、`s000304192` 583，各 10/10 | 中，后两个在别处也出现过 |

这个表保留早期采样。0.3.0 开发时另采样了十种基础型号。
