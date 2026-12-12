local pf_type = ProtoField.uint16("gridctl.type", "Packet Type", base.HEX)
local pf_paylen = ProtoField.uint16("gridctl.paylen", "Payload Length", base.DEC)
local pf_payload = ProtoField.bytes("gridctl.payload", "Payload bytes")
local pf_payload32 = ProtoField.uint32("gridctl.payload32", "Payload as 32-bit LE integer", base.DEC)
local pf_payload16 = ProtoField.uint16("gridctl.payload16", "Payload as 16-bit LE integer", base.HEX)
local pf_response = ProtoField.uint16("gridctl.response", "Response code", base.HEX)
local pf_origtype = ProtoField.uint16("gridctl.origtype", "Original request type", base.HEX)

p_gridctl = Proto ("GridCtl", "Nvidia GRID Control Protocol")

p_gridctl.fields = {
    pf_type,
    pf_paylen,
    pf_payload,
    pf_payload16,
    pf_payload32,
    pf_response,
    pf_origtype
}

function p_gridctl.dissector(buf, pkt, root)
    pkt.cols.protocol = p_gridctl.name
    local size = buf:len()
    local offset = 0
    while offset < size do
        local remaining = size - offset
        if remaining < 4 then
            pkt.desegment_offset = offset
            pkt.desegment_len = DESEGMENT_ONE_MORE_SEGMENT
            return
        end

        local ptype = buf(offset, 2):le_uint()
        local paylen = buf(offset + 2, 2):le_uint()
        local length = 4 + paylen
        if remaining < length then
            pkt.desegment_offset = offset
            pkt.desegment_len = length - remaining
            return
        end

        local subtree = root:add(p_gridctl, buf(offset, length))
        subtree:add(pf_type, buf(offset, 2), ptype)
        subtree:add(pf_paylen, buf(offset + 2, 2), paylen)
        local payload = offset + 4
        if ptype == 0x0204 and paylen >= 4 then
            subtree:add_le(pf_origtype, buf(payload, 2))
            subtree:add_le(pf_response, buf(payload + 2, 2))
            if paylen > 4 then
                subtree:add(pf_payload, buf(payload + 4, paylen - 4))
            end
        elseif paylen == 4 then
            subtree:add_le(pf_payload32, buf(payload, 4))
        elseif paylen == 2 then
            subtree:add_le(pf_payload16, buf(payload, 2))
        elseif paylen > 0 then
            subtree:add(pf_payload, buf(payload, paylen))
        end
        offset = offset + length
    end
end

function p_gridctl.init()
end

local tcp_dissector_table = DissectorTable.get("tcp.port")
tcp_dissector_table:add(47995, p_gridctl)