#pragma once
#include "src/virtual_usb/device.h"
#include "alkaidlab/ds5_core/ds5_core.h"
#include <array>
#include <mutex>
#include <optional>

namespace piulink {
class dualsense final : public virtual_usb::device {
public:
    explicit dualsense(unsigned slot);
    const virtual_usb::device_identity &identity() const override { return id_; }
    virtual_usb::control_result control(const virtual_usb::setup_packet &, std::span<const uint8_t>) override;
    bool has_interrupt(uint32_t endpoint, bool input) const override { return endpoint == (input ? 4u : 3u); }
    virtual_usb::control_result interrupt(uint32_t endpoint, bool input, std::span<const uint8_t>) override;
    std::chrono::nanoseconds iso_packet_period(uint8_t) const override { return {}; }
    bool iso_in(const virtual_usb::iso_in_request &, virtual_usb::iso_in_reply &) override { return false; }
    void bus_reset() override;
    void pad(uint32_t flags,uint8_t lt,uint8_t rt,int16_t lx,int16_t ly,int16_t rx,int16_t ry);
    bool feedback(uint8_t output[5]);
    void touch(uint8_t event, uint32_t id, float x, float y);
    void motion(uint8_t kind, float x, float y, float z);
    void battery(uint8_t kind, uint8_t percentage);
    bool triggers(uint8_t output[23]);
private:
    unsigned slot_;
    std::mutex lock_;
    AlkDs5State state_{};
    virtual_usb::device_identity id_;
    bool configured_{}, pending_feedback_{};
    std::array<uint8_t,5> feedback_{};
    struct contact {
        std::optional<uint32_t> pointer;
        std::array<uint8_t,4> report{0x80,0,0,0};
    };
    std::array<contact,2> contacts_{};
    uint8_t next_contact_{};
    std::array<int16_t,3> gyro_{}, accel_{};
    uint32_t sensor_stamp_{};
    std::chrono::steady_clock::time_point sensor_epoch_ = std::chrono::steady_clock::now();
    uint8_t battery_{5};
    std::array<uint8_t,11> left_trigger_{}, right_trigger_{};
    uint8_t known_triggers_{}, pending_triggers_{};
};
}
