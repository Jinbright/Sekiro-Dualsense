// SPDX-License-Identifier: GPL-3.0-or-later

fn main() {
    for e in [
        "XInputGetState=px_GetState,@2", "XInputSetState=px_SetState,@3", "XInputGetCapabilities=px_GetCapabilities,@4",
        "XInputEnable=px_Enable,@5", "XInputGetDSoundAudioDeviceGuids=px_GetDSoundAudioDeviceGuids,@6",
        "XInputGetBatteryInformation=px_GetBatteryInformation,@7", "XInputGetKeystroke=px_GetKeystroke,@8",
        "px_100,@100,NONAME", "px_101,@101,NONAME", "px_102,@102,NONAME", "px_103,@103,NONAME",
    ] {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{e}");
    }
}
