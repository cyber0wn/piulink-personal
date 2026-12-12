# PiuLink Windows USB devices

This x64 native component contains portions of the Foundation Sunshine source at [Git commit cb00cd6d](https://github.com/AlkaidLab/foundation-sunshine/tree/cb00cd6d3357ce795830c995e097643ded60ee39). See the preserved GPL version 3 license in `Foundation-GPL-3.0.txt`. The corresponding source for this component is in `engines/rust/host/native/usb-devices` of the source tree for the PiuLink build. Distribute the corresponding source with GPL binary releases.

Foundation supplies the UAC1 descriptor and sample-clock model, single-client loopback bridge, paced completions, Windows usbip-win2 controller, audio-default guard and controller button mapping. PiuLink adapts the bus transport for a HID interface and for owned-only attach and detach, adds OS controller detection, a native C ABI and a bounded signed PCM ingress. This implementation imports a DualSense-compatible HID device with USB VID 054C and PID 0CE6. It carries buttons, hat, analog axes, two touch contacts, gyroscope, accelerometer and battery reports. Rumble and lightbar use their HID valid flags. Raw left and right adaptive-trigger effect blocks retain their independent valid bits. The sensor scaling, report offsets and physical DualSense arrival flags follow Foundation’s Windows native client. The independently attached UAC1 capture endpoint is named PiuLink USB Microphone and accepts mono 48 kHz signed 16-bit PCM. The microphone identity uses the Foundation model's provisional VID/PID 1209:A1C0 with a distinct product and serial number. A production VID/PID allocation should be confirmed before distribution.

AlkaidLab DS5 Core, USB/IP Core and the included descriptor/feature vectors retain their respective Apache 2.0 licenses and upstream notices. They are bundled as DS5-Apache-2.0.txt, DS5-NOTICE.txt, USBIP-Apache-2.0.txt and USBIP-NOTICE.txt. ds5_vectors.h transcribes the unmodified hexadecimal fixture bytes kept in the source tree. Boost uses the Boost Software License. The GCC runtime uses GPLv3 with the GCC Runtime Library Exception. Winpthreads carries its own notice. These texts accompany the DLL in this directory.

The DLL uses the separately installed usbip-win2 controller and its tool under the machine-wide Windows Program Files directory. The build script does not distribute or install a kernel driver. The local model tests import the ordinary device descriptions over an ephemeral IPv4 loopback socket, exercise PCM, HID and feedback, and use an injected controller command runner. CTest also calls the production availability probe.

## Build

From a Windows checkout with CMake and Ninja on PATH, run the PowerShell entry point:

```powershell
.\engines\rust\host\native\usb-devices\Build.ps1 -OutputDirectory '<engine staging directory>' -ToolchainDirectory 'C:\msys64\ucrt64'
```

The build uses the 64-bit UCRT GCC toolchain and Boost 1.92.0 headers and libraries. It runs the model/import test before staging the DLL and notices. An existing engine staging directory is supported. The optional BuildDirectory parameter selects a separate build cache. The production probe needs both a machine-wide helper and a started usbip2_ude virtual bus. No device is attached by the build tests.
