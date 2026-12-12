"""Move authenticated Windows control packet routing into the shared Rust policy."""


def _replace_once(text, old, new, label):
    if text.count(old) != 1:
        raise ValueError(f"Unexpected Windows control route seam: {label}")
    return text.replace(old, new)


def windows_control_route(text):
    include = '#include "piulink_client_control_route.h"'
    if include not in text:
        text = _replace_once(
            text,
            '#include "piulink_android_control_poll.h"',
            '#include "piulink_android_control_poll.h"\n' + include,
            "header",
        )

    # The Rust route supplies the authenticated event kind, so remove the
    # second packet-table classification and pass the already selected kind
    # into the native payload parser/queue.
    start = text.index("static int asyncCallbackKind(")
    end = text.index("static uint16_t asyncCallbackController(", start)
    text = text[:start] + text[end:]
    start = text.index("static bool needsAsyncCallback(")
    end = text.index("static void queueAsyncCallback(", start)
    text = text[:start] + text[end:]
    text = _replace_once(
        text,
        "static void queueAsyncCallback(PNVCTL_ENET_PACKET_HEADER_V1 ctlHdr, int packetLength) {",
        "static void queueAsyncCallback(PNVCTL_ENET_PACKET_HEADER_V1 ctlHdr, int packetLength, int kind) {",
        "queue signature",
    )
    text = _replace_once(text, "    int kind = asyncCallbackKind(ctlHdr->type);\n", "", "queue classifier")

    text = _replace_once(
        text,
        "            // All below codepaths must free ctlHdr!!!\n",
        """            // All below codepaths must free ctlHdr!!!
            const uint16_t feedbackTypes[] = {
                (uint16_t)packetTypes[IDX_RUMBLE_DATA],
                (uint16_t)packetTypes[IDX_RUMBLE_TRIGGER_DATA],
                (uint16_t)packetTypes[IDX_SET_MOTION_EVENT],
                (uint16_t)packetTypes[IDX_SET_RGB_LED],
                (uint16_t)packetTypes[IDX_HDR_INFO]
            };
            PlClientControlRoute controlRoute = {0};
            if (!pl_client_control_route(ctlHdr->type, feedbackTypes,
                    (uint16_t)packetTypes[IDX_TERMINATION], 0x55A1, &controlRoute)) {
                free(ctlHdr);
                continue;
            }
""",
        "route call",
    )

    receive = text.index("static void controlReceiveThreadFunc(void* context) {")
    ack = "if (ctlHdr->type == 0x55A1 && packetLength == sizeof(*ctlHdr) + 8) {"
    hdr = "if (ctlHdr->type == packetTypes[IDX_HDR_INFO]) {"
    dispatch = """if (needsAsyncCallback(ctlHdr->type)) {
                queueAsyncCallback(ctlHdr, packetLength);
            }
            else if (ctlHdr->type == packetTypes[IDX_TERMINATION]) {"""
    pos = text.index(ack, receive)
    text = text[:pos] + text[pos:].replace(
        ack,
        "if ((controlRoute.flags & PL_CLIENT_CONTROL_ROUTE_ACK) && packetLength == sizeof(*ctlHdr) + 8) {",
        1,
    )
    pos = text.index(hdr, receive)
    text = text[:pos] + text[pos:].replace(
        hdr,
        "if (controlRoute.flags & PL_CLIENT_CONTROL_ROUTE_HDR) {",
        1,
    )
    text = _replace_once(
        text,
        dispatch,
        """if (controlRoute.flags & PL_CLIENT_CONTROL_ROUTE_ASYNC) {
                queueAsyncCallback(ctlHdr, packetLength, controlRoute.feedback_kind);
            }
            else if (controlRoute.flags & PL_CLIENT_CONTROL_ROUTE_TERMINATION) {""",
        "async/termination dispatch",
    )
    return text
