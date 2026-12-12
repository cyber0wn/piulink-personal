#include "piulink_usb_devices.h"
#include "src/platform/windows/usbip_device_transport.h"
#include "src/virtual_usb/uac1_microphone.h"
#include "ds5.h"
#include <boost/asio.hpp>
#include <array>
#include <cmath>
#include <cstdio>
#include <stdexcept>

namespace {
using tcp=boost::asio::ip::tcp;
using namespace std::chrono_literals;
void check(bool value,const char *why) { if(!value) throw std::runtime_error(why); }
void be(std::vector<uint8_t> &b,size_t i,uint32_t n) {
    for(int j=3;j>=0;--j){b[i+j]=uint8_t(n);n>>=8;}
}
uint32_t number(const std::vector<uint8_t> &b,size_t i){
    uint32_t result=0;for(size_t j=i;j<i+4;++j)result=(result<<8)|b[j];return result;
}
struct importer {
    boost::asio::io_context io;
    tcp::socket socket{io};
    unsigned sequence=0, detaches=0; std::string port,id; bool replaced=false;
    remote_usb::usbip_host_controller_config config(){
        remote_usb::usbip_host_controller_config config;
        config.command_runner=[this](const auto &,const std::vector<std::string> &a,auto,const auto &,auto) -> remote_usb::usbip_command_result {
            if(a.size()==1 && a[0]=="port") return {0,false,false,"Port 01: device in use at Full Speed\n -> usbip://127.0.0.1:"+port+"/"+(replaced?"other-device":id)+"\n",{}};
            if(a.size()==3 && a[0]=="detach" && a[1]=="--port" && a[2]=="1"){++detaches; return {0,false,false,{},{}};}
            check(a.size()==9 && a[0]=="--tcp-port" && a[2]=="attach" && a[4]=="127.0.0.1" && a[5]=="--bus-id" && a[7]=="--once" && a[8]=="--terse","restricted attach argv");
            port=a[1];id=a[6];
            socket.connect({boost::asio::ip::address_v4::loopback(),uint16_t(std::stoul(port))});
            std::vector<uint8_t> req(40);req[0]=1;req[1]=0x11;req[2]=0x80;req[3]=3;
            std::copy(id.begin(),id.end(),req.begin()+8);
            boost::asio::write(socket,boost::asio::buffer(req));std::array<uint8_t,320> ack{};
            boost::asio::read(socket,boost::asio::buffer(ack));check(ack[3]==3 && ack[7]==0,"loopback import");
            return {0,false,false,"1\n",{}};
        };
        return config;
    }
    std::vector<uint8_t> submit(uint32_t ep,bool input,uint32_t length,std::array<uint8_t,8> setup={},std::vector<uint8_t> data={},bool iso=false) {
        std::vector<uint8_t> req(48);
        be(req,0,1);be(req,4,++sequence);be(req,8,0x20001);be(req,12,input?1:0);be(req,16,ep);be(req,24,length);
        be(req,32,iso?1:0xffffffffu);std::copy(setup.begin(),setup.end(),req.begin()+40);
        req.insert(req.end(),data.begin(),data.end());
        if(iso){req.resize(req.size()+16);be(req,52,length);}
        boost::asio::write(socket,boost::asio::buffer(req));
        std::vector<uint8_t> head(48);boost::asio::read(socket,boost::asio::buffer(head));
        check(number(head,0)==3 && number(head,4)==sequence && number(head,20)==0,"USB/IP submit completion");
        auto size=number(head,24);check(size<=length,"completion length");
        std::vector<uint8_t> reply((input?size:0)+(iso?16:0));
        if(!reply.empty())boost::asio::read(socket,boost::asio::buffer(reply));
        if(iso)reply.resize(size);
        return reply;
    }
};
void microphone_case(){
    virtual_usb::uac1_microphone model;
    importer peer;
    platf::usbip_device_transport t({"piu-mic-test","/piulink/mic",2,1},peer.config());
    check(t.attach(model,3s),"microphone attachment");
    const auto desc=peer.submit(0,true,18,{0x80,6,0,1,0,0,18,0});
    check(desc.size()==18 && desc[8]==9 && desc[9]==0x12,"UAC identity");
    peer.submit(0,false,0,{0,9,1,0,0,0,0,0});
    check(!model.stats().capturing,"no recording demand at idle");
    peer.submit(0,false,0,{1,11,1,0,1,0,0,0});
    check(model.stats().capturing,"capture alternate setting");
    std::vector<int16_t> tone(4096);
    for(size_t i=0;i<tone.size();++i)tone[i]=int16_t(9000*std::sin(2*3.141592653589793*500*i/48000));
    check(model.write_pcm(tone.data(),tone.size())>1024,"microphone write");
    unsigned nonzero=0, cross=0;int prev=0;
    for(int frame=0;frame<10;++frame) {
        const auto block=peer.submit(1,true,98,{},{},true);
        for(size_t i=0;i+1<block.size();i+=2){
            const int sample=int16_t(uint16_t(block[i])|(uint16_t(block[i+1])<<8));
            if(sample!=0)++nonzero;if(prev<=0&&sample>0)++cross;prev=sample;
        }
    }
    check(nonzero>400 && cross>=4 && cross<=6,"500 Hz PCM over paced isochronous USB/IP");
    for (unsigned i=0;i<64;++i) check(model.accept_pcm(tone.data(),tone.size()),"full ring keeps PCM session alive");
    check(t.status().state==virtual_usb::transport_state::attached && model.stats().frames_dropped>0,"overflow counted without disconnect");
    check(!model.accept_pcm(nullptr,1) && !model.accept_pcm(tone.data(),48001),"invalid PCM declined");
    peer.submit(0,false,0,{1,11,0,0,1,0,0,0});check(!model.stats().capturing,"recording release");
    t.detach();t.detach();check(peer.detaches==1,"lease detach exactly once");
}
void controller_case(bool replaced){
    piulink::dualsense model(2);importer peer;
    platf::usbip_device_transport t({"piu-ds5-test","/piulink/pad",2,1},peer.config());
    check(t.attach(model,3s),"pad attachment");
    const auto desc=peer.submit(0,true,18,{0x80,6,0,1,0,0,18,0});
    check(desc[8]==0x4c && desc[9]==5 && desc[10]==0xe6 && desc[11]==0x0c,"DS5 identity");
    auto cfg=peer.submit(0,true,41,{0x80,6,0,2,0,0,41,0});
    check(cfg[4]==1 && cfg[14]==3 && cfg[29]==0x84 && cfg[36]==3,"single HID interface with both endpoints");
    auto hid=peer.submit(0,true,512,{0x81,6,0,0x22,0,0,0,2});check(hid.size()>200,"HID report descriptor");
    peer.submit(0,false,0,{0,9,1,0,0,0,0,0});
    model.pad(0x1001,255,32,-32768,32767,32767,-32768);
    auto input=peer.submit(4,true,64);
    check(input.size()==64 && input[0]==1 && input[1]==0 && input[2]==0 && input[3]==255 && input[4]==255 && input[5]==255 && input[8]==0x20,"buttons/hat/triggers/axes");
    check(input[33]==0x80 && input[37]==0x80,"no phantom touch at attach");
    model.touch(1,42,0.5f,1.f); model.touch(1,170,1.f,0.f);
    model.motion(1,0.f,9.80665f,0.f); model.motion(2,-10.f,0.f,10.f);
    model.battery(3,75);
    auto read_extended = [&] {
        const auto bytes = peer.submit(4,true,64);
        AlkDs5ExtendedInput decoded{};
        decoded.struct_size=sizeof(decoded); decoded.abi=ALK_DS5_CORE_ABI_VERSION;
        check(alk_ds5_parse_input_report_ex(bytes.data(),bytes.size(),&decoded)==ALK_DS5_OK,"extended HID input decode");
        return decoded;
    };
    auto extended=read_extended();
    check(extended.touch[0].active && extended.touch[1].active &&
        extended.touch[0].contact_id!=extended.touch[1].contact_id &&
        extended.touch[0].x==960 && extended.touch[0].y==943 && extended.touch[1].x==1920,"two independent contacts");
    check(extended.motion.gyro[0]==-164 && extended.motion.gyro[2]==164 &&
        extended.motion.accelerometer[1]==8192 && extended.motion.sensor_timestamp!=0,"motion units and sensor clock");
    check(extended.battery.level_steps==8 && extended.battery.charging_state==1,"charging battery");
    model.touch(2,42,0.f,0.f); model.touch(3,170,.25f,.5f);
    extended=read_extended();
    check(!extended.touch[0].active && extended.touch[1].active && extended.touch[1].x==480,"move and independent release");
    model.touch(7,0,0.f,0.f); model.battery(5,255); extended=read_extended();
    check(!extended.touch[1].active && extended.battery.full && extended.battery.level_steps==10,"cancel and full charge");
    std::vector<uint8_t> out(48);out[0]=2;out[1]=1;out[2]=4;out[3]=17;out[4]=99;out[45]=6;out[46]=7;out[47]=8;
    peer.submit(3,false,out.size(),{},out);
    std::array<uint8_t,5> feedback{};check(model.feedback(feedback.data()) && feedback==std::array<uint8_t,5>{17,99,6,7,8},"rumble/RGB");
    check(!model.feedback(feedback.data()),"feedback consumed once");
    std::array<uint8_t,23> effects{};
    check(!model.triggers(effects.data()),"motor and light output do not set trigger flags");
    out.assign(48,0); out[0]=2; out[1]=8;
    for (unsigned i=0; i<11; ++i) out[22+i]=uint8_t(0xa0+i);
    peer.submit(3,false,out.size(),{},out);
    out[1]=4; for (unsigned i=0; i<11; ++i) out[11+i]=uint8_t(0xb0+i);
    peer.submit(3,false,out.size(),{},out);
    check(model.triggers(effects.data()) && effects[0]==12 &&
        std::equal(effects.begin()+1,effects.begin()+12,out.begin()+22) &&
        std::equal(effects.begin()+12,effects.end(),out.begin()+11),"coalesced side-specific raw effects");
    check(!model.feedback(feedback.data()) && !model.triggers(effects.data()),"independent feedback consumed once");
    peer.submit(3,false,out.size(),{},out); check(!model.triggers(effects.data()),"unchanged effect suppressed");
    out[1]=8; std::fill_n(out.begin()+22,11,0);
    peer.submit(0,false,out.size(),{0x21,9,2,2,0,0,48,0},out);
    check(model.triggers(effects.data()) && effects[0]==8 &&
        std::all_of(effects.begin()+1,effects.begin()+12,[](auto v){return v==0;}),"left-only SET_REPORT clear");
    peer.replaced=replaced;t.detach();check(peer.detaches==(replaced?0u:1u),"preserve replacement port owner");
}
}
int main(){
    try {
        microphone_case();controller_case(false);controller_case(true);
        auto flags=piulink_usb_probe();
        check(!piulink_usb_open(9,0) && !piulink_usb_open(1,16),"invalid devices declined");
        if(!flags)check(!piulink_usb_open(1,0) && !piulink_usb_open(2,0),"unavailable driver");
        std::printf("PASS localhost USB/IP import, UAC1 demand, 500 Hz PCM and full-ring recovery; DS5 two contacts, gyro, accel, battery, raw trigger effects, rumble/RGB; owned detach, reused port preserved; actual machine probe=%u\n",flags);
        return 0;
    } catch(const std::exception &e){std::fprintf(stderr,"FAILED: %s\n",e.what());return 1;}
}
