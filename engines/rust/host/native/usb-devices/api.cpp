#define PIULINK_USB_IMPLEMENTATION
#include "piulink_usb_devices.h"
#include "machine.h"
#include "ds5.h"
#include "src/virtual_usb/uac1_microphone.h"
#include "src/platform/windows/usbip_device_transport.h"
#include "src/platform/windows/audio_default_guard.h"
#include <bcrypt.h>
#include <condition_variable>
#include <thread>

namespace {
using namespace std::chrono_literals;
using mic = virtual_usb::uac1_microphone;
struct unique_slot {
    HANDLE event{};
    ~unique_slot() { if (event) CloseHandle(event); }
    bool acquire(unsigned kind,unsigned slot) {
        auto name = L"Global\\PiuLinkUsbDeviceV1-"+std::to_wstring(kind)+L"-"+std::to_wstring(slot);
        event=CreateEventW(nullptr,TRUE,FALSE,name.c_str());
        return event && GetLastError()!=ERROR_ALREADY_EXISTS;
    }
};
struct device_lease {
    unique_slot reservation;
    std::unique_ptr<virtual_usb::device> model;
    std::unique_ptr<platf::usbip_device_transport> transport;
    mic *microphone{};
    piulink::dualsense *pad{};
    std::vector<platf::audio::default_endpoint> old_defaults;
    std::set<std::wstring> old_endpoints;
    std::mutex lock;
    std::condition_variable wake;
    bool stopping{};
    std::thread watcher;
    bool alive() const { return transport && transport->status().state==virtual_usb::transport_state::attached; }
    void restore() { platf::audio::restore_default_endpoints(old_defaults,{L"PiuLink USB Microphone"},&old_endpoints); }
    void watch() {
        watcher=std::thread([this] {
            try {
                std::unique_lock guard(lock);
                for (unsigned i=0; i<32 && !stopping; ++i) {
                    guard.unlock(); restore(); guard.lock();
                    wake.wait_for(guard,250ms,[this]{return stopping;});
                }
            } catch (...) { /* COM endpoint discovery may be temporarily unavailable. */ }
        });
    }
    ~device_lease() {
        { std::lock_guard guard(lock); stopping=true; }
        wake.notify_all();
        if (watcher.joinable()) watcher.join();
        if (microphone && !old_defaults.empty()) try { restore(); } catch (...) {}
        transport.reset();
    }
};
}
uint32_t piulink_usb_probe() {
    try { return piulink::controller_available() ? 3u : 0u; } catch (...) { return 0; }
}
void *piulink_usb_open(uint32_t kind,uint32_t slot) {
    try {
        if (!((kind==1 && slot==0) || (kind==2 && slot<16)) || !(piulink_usb_probe() & kind)) return nullptr;
        auto lease=std::make_unique<device_lease>();
        if (!lease->reservation.acquire(kind,slot)) return nullptr;
        if(kind==1) {
            auto defaults=platf::audio::capture_default_endpoints();
            if (!defaults) return nullptr;
            lease->old_defaults=std::move(*defaults);
            lease->old_endpoints=platf::audio::capture_active_endpoint_ids();
            auto model=std::make_unique<mic>();
            lease->microphone=model.get(); lease->model=std::move(model);
        } else {
            auto model=std::make_unique<piulink::dualsense>(slot);
            lease->pad=model.get(); lease->model=std::move(model);
        }
        std::array<uint8_t,12> random{};
        if (BCryptGenRandom(nullptr,random.data(),random.size(),BCRYPT_USE_SYSTEM_PREFERRED_RNG)!=0) return nullptr;
        std::string id="piu-";
        const char hex[]="0123456789abcdef";
        for(auto b:random){ id+=hex[b>>4]; id+=hex[b&15]; }
        platf::usbip_bus_address address{id,"/sys/devices/piulink/"+id,2,kind==1 ? 1u : 2u+slot};
        lease->transport=std::make_unique<platf::usbip_device_transport>(address);
        if (!lease->transport->attach(*lease->model,8s)) return nullptr;
        if (lease->microphone) lease->watch();
        return lease.release();
    } catch (...) { return nullptr; }
}
int32_t piulink_usb_alive(void *p) {
    try { return p && static_cast<device_lease*>(p)->alive(); } catch (...) { return 0; }
}
int32_t piulink_usb_pcm_requested(void *p) {
    auto lease=static_cast<device_lease*>(p);
    try { return piulink_usb_alive(p) && lease->microphone && lease->microphone->stats().capturing; } catch (...) { return 0; }
}
int32_t piulink_usb_pcm(void *p,const int16_t *samples,uint32_t frames) {
    auto lease=static_cast<device_lease*>(p);
    try { return samples && piulink_usb_alive(p) && lease->microphone && lease->microphone->accept_pcm(samples,frames); } catch (...) { return 0; }
}
int32_t piulink_usb_pad(void *p,uint32_t buttons,uint8_t lt,uint8_t rt,int16_t lx,int16_t ly,int16_t rx,int16_t ry) {
    auto lease=static_cast<device_lease*>(p);
    if(!piulink_usb_alive(p) || !lease->pad) return 0;
    try { lease->pad->pad(buttons,lt,rt,lx,ly,rx,ry); return 1; } catch (...) { return 0; }
}
int32_t piulink_usb_feedback(void *p,uint8_t out[5]) {
    auto lease=static_cast<device_lease*>(p);
    try { return out && piulink_usb_alive(p) && lease->pad && lease->pad->feedback(out); } catch (...) { return 0; }
}
namespace {
template<typename Function> int32_t with_pad(void *p, Function call) {
    auto *lease = static_cast<device_lease*>(p);
    try {
        return lease && lease->pad && lease->alive() && call(*lease->pad);
    } catch (...) { return 0; }
}
}
int32_t piulink_usb_pad_touch(void *p,uint8_t event,uint32_t pointer,float x,float y) {
    return with_pad(p,[&](auto &pad) { pad.touch(event,pointer,x,y); return true; });
}
int32_t piulink_usb_pad_motion(void *p,uint8_t kind,float x,float y,float z) {
    return with_pad(p,[&](auto &pad) { pad.motion(kind,x,y,z); return true; });
}
int32_t piulink_usb_pad_battery(void *p,uint8_t kind,uint8_t percentage) {
    return with_pad(p,[&](auto &pad) { pad.battery(kind,percentage); return true; });
}
int32_t piulink_usb_pad_triggers(void *p,uint8_t out[23]) {
    return out && with_pad(p,[&](auto &pad) { return pad.triggers(out); });
}
void piulink_usb_close(void *p) { delete static_cast<device_lease*>(p); }
