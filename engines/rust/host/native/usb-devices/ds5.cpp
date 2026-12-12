#include "ds5.h"
#include "ds5_vectors.h"
#include "src/ds5/button_map.h"
#include <algorithm>
#include <cmath>
#include <string>
using virtual_usb::control_result;

namespace {
constexpr uint8_t device_desc[] = {18,1,0,2,0,0,0,64,0x4c,0x05,0xe6,0x0c,0,1,1,2,3,1};
constexpr uint8_t hid_desc[] = {9,0x21,0x11,0x01,0,1,0x22,uint8_t(sizeof(hid_report)),uint8_t(sizeof(hid_report)>>8)};
std::vector<uint8_t> configuration() {
    std::vector<uint8_t> data{9,2,41,0,1,1,0,0x80,50, 9,4,0,0,2,3,0,0,0};
    data.insert(data.end(),std::begin(hid_desc),std::end(hid_desc));
    data.insert(data.end(),{7,5,0x84,3,64,0,4, 7,5,0x03,3,64,0,4});
    return data;
}
std::vector<uint8_t> string_desc(std::string text) {
    std::vector<uint8_t> data{uint8_t(2 + 2*text.size()),3};
    for (char ch:text) { data.push_back(uint8_t(ch)); data.push_back(0); }
    return data;
}
template <size_t N> std::vector<uint8_t> copy_bytes(const uint8_t (&a)[N]) { return {a,a+N}; }
}
namespace piulink {
dualsense::dualsense(unsigned slot):slot_(slot) {
    id_.vendor_id=0x054c; id_.product_id=0x0ce6; id_.device_bcd=0x0100;
    id_.speed=virtual_usb::bus_speed::full; id_.interfaces={{3,0,0}};
    state_.struct_size=sizeof(state_); state_.abi=ALK_DS5_CORE_ABI_VERSION;
    pad(0,0,0,0,0,0,0);
}
void dualsense::pad(uint32_t flags,uint8_t lt,uint8_t rt,int16_t lx,int16_t ly,int16_t rx,int16_t ry) {
    std::lock_guard guard(lock_);
    state_.buttons=ds5::button_map::buttons(flags,lt,rt); state_.hat=ds5::button_map::hat(flags);
    state_.left_trigger=lt; state_.right_trigger=rt;
    state_.left_x=ds5::button_map::stick_x(lx); state_.right_x=ds5::button_map::stick_x(rx);
    state_.left_y=ds5::button_map::stick_y(ly); state_.right_y=ds5::button_map::stick_y(ry);
}
void dualsense::bus_reset() {
    std::lock_guard guard(lock_);
    configured_=false; pending_feedback_=false; feedback_={};
    known_triggers_=pending_triggers_=0; left_trigger_={}; right_trigger_={};
    contacts_={}; next_contact_=0;
}
void dualsense::touch(uint8_t event, uint32_t id, float x, float y) {
    std::lock_guard guard(lock_);
    if (event == 7) {
        for (auto &contact : contacts_) {
            contact.pointer.reset();
            contact.report[0] |= 0x80;
        }
        return;
    }
    if (event < 1 || event > 4) return;
    auto it = std::find_if(contacts_.begin(), contacts_.end(), [id](const contact &v) { return v.pointer == id; });
    if (event == 2 || event == 4) {
        if (it != contacts_.end()) {
            it->pointer.reset();
            it->report[0] |= 0x80;
        }
        return;
    }
    if (!std::isfinite(x) || !std::isfinite(y)) return;
    if (it == contacts_.end()) {
        if (event != 1) return;
        it = std::find_if(contacts_.begin(), contacts_.end(), [](const contact &v) { return !v.pointer; });
        if (it == contacts_.end()) return;
        // A 32-bit protocol pointer may collide in a 7-bit HID tracking ID.
        const auto &other = it == contacts_.begin() ? contacts_.back() : contacts_.front();
        if (other.pointer && (next_contact_ & 0x7f) == other.report[0]) ++next_contact_;
        it->pointer = id;
        it->report[0] = next_contact_++ & 0x7f;
    }
    auto px = uint16_t(std::clamp(x, 0.f, 1.f) * 1920.f);
    auto py = uint16_t(std::clamp(y, 0.f, 1.f) * 943.f);
    it->report[1] = uint8_t(px);
    it->report[2] = uint8_t((px >> 8) | (py << 4));
    it->report[3] = uint8_t(py >> 4);
}

void dualsense::motion(uint8_t kind, float x, float y, float z) {
    if ((kind != 1 && kind != 2) || !std::isfinite(x) || !std::isfinite(y) || !std::isfinite(z)) return;
    std::lock_guard guard(lock_);
    const double scale = kind == 1 ? 8192.0 / 9.80665 : 16.4;
    const auto convert = [scale](float value) {
        return int16_t(std::lround(std::clamp(value * scale, -32768., 32767.)));
    };
    (kind == 1 ? accel_ : gyro_) = std::array<int16_t,3>{convert(x), convert(y), convert(z)};
    const auto elapsed = std::chrono::duration_cast<std::chrono::microseconds>(
        std::chrono::steady_clock::now() - sensor_epoch_).count();
    sensor_stamp_ = uint32_t(uint64_t(elapsed) * 3u);
}

void dualsense::battery(uint8_t kind, uint8_t percentage) {
    std::lock_guard guard(lock_);
    const unsigned level = percentage == 255 ? 5 : (std::min<unsigned>(percentage,100) + 5) / 10;
    battery_ = kind == 5 ? 0x2a : uint8_t((kind == 3 ? 0x10 : 0) | level);
}

bool dualsense::triggers(uint8_t output[23]) {
    std::lock_guard guard(lock_);
    if (!pending_triggers_) return false;
    output[0] = pending_triggers_;
    std::copy(left_trigger_.begin(), left_trigger_.end(), output + 1);
    std::copy(right_trigger_.begin(), right_trigger_.end(), output + 12);
    pending_triggers_ = 0;
    return true;
}

bool dualsense::feedback(uint8_t output[5]) {
    std::lock_guard guard(lock_);
    if (!pending_feedback_) return false;
    std::copy(feedback_.begin(),feedback_.end(),output); pending_feedback_=false; return true;
}
control_result dualsense::interrupt(uint32_t ep,bool input,std::span<const uint8_t> bytes) {
    std::lock_guard guard(lock_);
    if (!configured_ || !has_interrupt(ep,input)) return control_result::stalled();
    if (input) {
        ++state_.sequence;
        std::vector<uint8_t> report(ALK_DS5_USB_INPUT_REPORT_BYTES);
        size_t length=0;
        if (alk_ds5_build_input_report(&state_,report.data(),report.size(),&length)!=ALK_DS5_OK) return control_result::stalled();
        report[7] = uint8_t(state_.sequence);
        const auto write_axes = [&](size_t offset, const std::array<int16_t,3> &axes) {
            for (size_t i=0; i<axes.size(); ++i) {
                const auto value = uint16_t(axes[i]);
                report[offset + 2*i] = uint8_t(value);
                report[offset + 2*i + 1] = uint8_t(value >> 8);
            }
        };
        write_axes(16, gyro_); write_axes(22, accel_);
        for (unsigned i=0; i<4; ++i) report[28+i] = uint8_t(sensor_stamp_ >> (8*i));
        for (size_t i=0; i<contacts_.size(); ++i)
            std::copy(contacts_[i].report.begin(), contacts_[i].report.end(), report.begin()+33+4*i);
        report[53] = battery_;
        report.resize(length); return control_result::ok(std::move(report));
    }
    AlkDs5Feedback update{}; update.struct_size=sizeof(update); update.abi=ALK_DS5_CORE_ABI_VERSION;
    if (alk_ds5_parse_output_report_ex(bytes.data(),bytes.size(),&update)!=ALK_DS5_OK) return control_result::stalled();
    if ((update.valid_flag0 & 1) || (update.valid_flag2 & 4)) {
        feedback_[0]=update.motor_right; feedback_[1]=update.motor_left; pending_feedback_=true;
    }
    const auto take_trigger = [&](uint8_t bit, const uint8_t *raw, std::array<uint8_t,11> &last) {
        if ((update.valid_flag0 & bit) &&
            (!(known_triggers_ & bit) || !std::equal(last.begin(), last.end(), raw))) {
            std::copy_n(raw, last.size(), last.begin());
            known_triggers_ |= bit;
            pending_triggers_ |= bit;
        }
    };
    take_trigger(0x08, update.left_trigger.raw, left_trigger_);
    take_trigger(0x04, update.right_trigger.raw, right_trigger_);
    if (update.valid_flag1 & 4) {
        std::copy_n(update.lightbar_rgb,3,feedback_.begin()+2); pending_feedback_=true;
    }
    return control_result::ok();
}
control_result dualsense::control(const virtual_usb::setup_packet &q,std::span<const uint8_t> payload) {
    std::vector<uint8_t> out;
    const unsigned kind=q.value>>8, index=q.value&255;
    if (q.type()==0 && q.request==6 && q.device_to_host()) {
        switch(kind) {
        case 1: out=copy_bytes(device_desc); break;
        case 2: out=configuration(); break;
        case 3:
            switch(index) {
            case 0: out={4,3,9,4}; break;
            case 1: out=string_desc("Sony Interactive Entertainment"); break;
            case 2: out=string_desc("DualSense Wireless Controller"); break;
            case 3: out=string_desc("PIULINKDS5-"+std::to_string(slot_)); break;
            default: return control_result::stalled();
            } break;
        case 0x21: out=copy_bytes(hid_desc); break;
        case 0x22: out=copy_bytes(hid_report); break;
        default: return control_result::stalled();
        }
    } else if (q.type()==0 && q.request==9 && !q.device_to_host() && q.value<=1) {
        std::lock_guard guard(lock_); configured_=q.value==1;
    } else if (q.type()==0 && q.request==8 && q.device_to_host()) {
        std::lock_guard guard(lock_); out={uint8_t(configured_)};
    } else if (q.type()==0 && q.request==0 && q.device_to_host()) out={0,0};
    else if (q.type()==0 && q.request==10 && q.device_to_host()) out={0};
    else if (q.type()==0 && !q.device_to_host() && (q.request==5 || (q.request==11 && q.value==0) || (q.request==1 && q.value==0))) {}
    else if (q.type()==1 && q.request==1 && q.device_to_host() && kind==3) {
        if (index==5) out=copy_bytes(calibration);
        else if (index==0x20) out=copy_bytes(firmware);
        else if (index==9) { out.resize(20); out[0]=9;out[1]=uint8_t(slot_+1);out[6]=0x02; }
        else return control_result::stalled();
    } else if (q.type()==1 && q.request==9 && !q.device_to_host() && kind==2) {
        return interrupt(3,false,payload);
    } else if (q.type()==1 && !q.device_to_host() && (q.request==10 || q.request==11)) {}
    else return control_result::stalled();
    if(out.size()>q.length) out.resize(q.length);
    return control_result::ok(std::move(out));
}
}
