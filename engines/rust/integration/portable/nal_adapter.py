"""Adapt Moonlight AVC/HEVC depacketization to the shared Rust parser."""

def convert_payload(code, *, harmony=False):
    def section(start, end, new):
        nonlocal code
        if code.count(start) != 1 or code.count(end) != 1:
            raise RuntimeError("Unexpected Moonlight depacketizer: " + start)
        a = code.index(start)
        code = code[:a] + new + code[code.index(end, a):]

    capability = "(VideoCallbacks.capabilities & CAPABILITY_PRESERVE_HEVC_SEI) != 0" if harmony else "false"
    validation = """static bool shouldPreserveHevcSei(PBUFFER_DESC buffer) {
    return retainSei() && isHevc() &&
           pl_nal_kind(buffer->data + buffer->offset, buffer->length, true) == PL_SEI;
}
""" if harmony else ""
    policy = f"static bool retainSei(void) {{ return {capability}; }}\n"
    section("// NB: This function also ensures", "void validateDecodeUnitForPlayback", """
typedef struct { uint32_t offset, end; bool reference; } PlNalFragment;
enum { PL_OTHER, PL_SPS, PL_PPS, PL_VPS, PL_AUD, PL_SEI, PL_REFERENCE };
uint8_t pl_nal_kind(const char*, uint32_t, bool);
uint32_t pl_nal_leading_policy(const char*, uint32_t, bool, bool);
bool pl_nal_idr(const char*, uint32_t, bool, bool);
uint32_t pl_nal_next(const char*, uint32_t);
bool pl_nal_fragment_policy(const char*, uint32_t, bool, bool, PlNalFragment*);
static bool isHevc(void) { return (NegotiatedVideoFormat & VIDEO_FORMAT_MASK_H265) != 0; }
""" + policy + validation + "\n")
    section("static bool isSeqReferenceFrameStart", "// Reassemble the frame with", "")
    section("static int getBufferFlags", "// As an optimization", """static int getBufferFlags(char* data, int length) {
    if (!(NegotiatedVideoFormat & (VIDEO_FORMAT_MASK_H264 | VIDEO_FORMAT_MASK_H265)))
        return BUFFER_TYPE_PICDATA;
    switch (pl_nal_kind(data, length, isHevc())) {
        case PL_SPS: return BUFFER_TYPE_SPS;
        case PL_PPS: return BUFFER_TYPE_PPS;
        case PL_VPS: return BUFFER_TYPE_VPS;
        default: return BUFFER_TYPE_PICDATA;
    }
}

""")
    section("static void processAvcHevcRtpPayloadSlow", "// Dumps the decode unit queue", """static void processAvcHevcRtpPayloadSlow(PBUFFER_DESC pos, PLENTRY_INTERNAL* existingEntry) {
    PlNalFragment fragment;
    while (pl_nal_fragment_policy(pos->data + pos->offset, pos->length, isHevc(), retainSei(), &fragment)) {
        int start = pos->offset + fragment.offset;
#ifdef FORCE_3_BYTE_START_SEQUENCES
        ++start;
#endif
        if (fragment.reference) {
            waitingForIdrFrame = waitingForRefInvalFrame = waitingForNextSuccessfulFrame = false;
            frameType = FRAME_TYPE_IDR;
            if (nextFrameNumber == 1)
                Limelog("Rust Annex B first reference slice: %s\\n", isHevc() ? "HEVC" : "AVC");
        }
        queueFragment(fragment.reference ? existingEntry : NULL, pos->data, start,
                      pos->offset + fragment.end - start);
        pos->offset += fragment.end;
        pos->length -= fragment.end;
    }
}

""")
    section("            // The Annex B NALU start prefix", "        }\n    }\n    else {\n        // There is no frame header", """            unsigned int skip = pl_nal_leading_policy(currentPos.data + currentPos.offset, currentPos.length, isHevc(), retainSei());
            currentPos.offset += skip;
            currentPos.length -= skip;
""")
    idr = ("(isIdrFrameStart(&currentPos) ||\n             isIdrFrameStartAfterPreservedSei(&currentPos))"
           if harmony else "isIdrFrameStart(&currentPos)")
    if code.count(idr) != 1:
        raise ValueError("Unexpected IDR dispatch")
    code = code.replace(idr, "pl_nal_idr(currentPos.data + currentPos.offset, currentPos.length, isHevc(), retainSei())")
    if code.count("firstPacket && isPictureParameterSetNal(&currentPos)") != 1 or code.count("skipToNextNal(&currentPos);") != 1:
        raise ValueError("Unexpected P-frame parameter set dispatch")
    code = code.replace("firstPacket && isPictureParameterSetNal(&currentPos)",
                        "firstPacket && pl_nal_kind(currentPos.data + currentPos.offset, currentPos.length, isHevc()) == PL_PPS")
    code = code.replace("skipToNextNal(&currentPos);", """unsigned int skip = pl_nal_next(currentPos.data + currentPos.offset, currentPos.length);
                currentPos.offset += skip;
                currentPos.length -= skip;""")
    return code
