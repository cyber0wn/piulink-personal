-- H264 NAL Parser
-- Version: 1.0
-- Cameron Gutman

-- NAL header
local nal_start = ProtoField.bytes("nal.start", "H264 NAL Start Sequence") -- 4 Byte Start
local nal_type = ProtoField.uint8("nal.type", "H264 NAL Type") -- 1 byte NAL type
local nal_data = ProtoField.bytes("nal.data", "H264 NAL Data") -- variable byte NAL data

p_h264raw = Proto("h264raw", "H264 Raw NAL Parser")
p_h264raw.fields = {
    nal_start,
	nal_type,
	nal_data
    }

function p_h264raw.dissector(buf, pkt, root)
    pkt.cols.protocol = p_h264raw.name
    local subtree = root:add(p_h264raw, buf())
    local size = buf:len()
    local data_start = 0
    local i = 0
    while i + 3 <= size do
        local prefix
        if i + 4 <= size and buf(i, 4):uint() == 1 then
            prefix = 4
        elseif buf(i, 3):uint() == 1 then
            prefix = 3
        end
        if prefix then
            if i > data_start then
                subtree:add(nal_data, buf(data_start, i - data_start))
            end
            subtree:add(nal_start, buf(i, prefix))
            i = i + prefix
            if i < size then
                local header = buf(i, 1)
                subtree:add(nal_type, header, header:uint() % 32)
                i = i + 1
            end
            data_start = i
        else
            i = i + 1
        end
    end
    if data_start < size then
        subtree:add(nal_data, buf(data_start))
    end
end

function p_h264raw.init()
end


local udp_dissector_table = DissectorTable.get("rtp.pt")
udp_dissector_table:add(96, p_h264raw)



