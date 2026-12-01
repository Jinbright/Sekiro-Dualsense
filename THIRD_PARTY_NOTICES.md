# Third-party notices

## DualSense adaptive trigger encodings

`probe/src/trigger.rs` writes trigger-effect blocks whose byte layout follows
"ExtendInput.DataTools.DualSense.TriggerEffectGenerator" by John "Nielk1" Klein:
https://gist.github.com/Nielk1/6d54cc2c00d2201ccb8c2720ad7538db

The code here is an independent Rust implementation of those layouts. The
original work carries this notice:

> MIT License
>
> Copyright (c) 2021-2022 John "Nielk1" Klein
>
> Permission is hereby granted, free of charge, to any person obtaining a copy
> of this software and associated documentation files (the "Software"), to deal
> in the Software without restriction, including without limitation the rights
> to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
> copies of the Software, and to permit persons to whom the Software is
> furnished to do so, subject to the following conditions:
>
> The above copyright notice and this permission notice shall be included in
> all copies or substantial portions of the Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
> IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
> FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
> AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
> LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
> OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
> SOFTWARE.

## Other knowledge used

Field names, offsets and flag bits of the DualSense USB output report were taken
from the Linux kernel driver `drivers/hid/hid-playstation.c` (GPL-2.0-or-later).
Only facts about the report layout were used; no driver code was copied.

## Rust libraries

The programs contain the `windows` crates (Microsoft), `eframe` / `egui` (Emil Ernerfeldt and
contributors) and their dependencies. Their exact list and licence texts are collected by
`tools/licenses.ps1` into `THIRD_PARTY_LICENSES.txt`, which is part of every release archive.
