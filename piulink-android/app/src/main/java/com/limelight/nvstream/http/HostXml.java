package com.limelight.nvstream.http;

import org.xmlpull.v1.XmlPullParserException;

import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.LinkedList;

/** Converts the Rust GameStream XML result to the Android application's model. */
final class HostXml {
    private static final int MALFORMED = 0;
    private static final int MISSING = 1;
    private static final int FIELD = 2;
    private static final int APP_LIST = 3;
    private static final int HOST_ERROR = 4;

    static {
        System.loadLibrary("moonlight-core");
    }

    private HostXml() { }

    private static native byte[] nativeParse(byte[] xml, byte[] field);

    private static String text(ByteBuffer buffer) {
        int length = buffer.getInt();
        if (length < 0) return null;
        byte[] utf8 = new byte[length];
        buffer.get(utf8);
        return new String(utf8, StandardCharsets.UTF_8);
    }

    private static ByteBuffer parse(String xml, String field) throws XmlPullParserException {
        byte[] result = nativeParse(xml.getBytes(StandardCharsets.UTF_8),
                field == null ? null : field.getBytes(StandardCharsets.UTF_8));
        if (result == null) throw new XmlPullParserException("Host response could not be parsed");
        return ByteBuffer.wrap(result).order(ByteOrder.LITTLE_ENDIAN);
    }

    static String field(String xml, String field, boolean required) throws IOException, XmlPullParserException {
        ByteBuffer result = parse(xml, field);
        switch (result.getInt()) {
            case FIELD: return text(result);
            case MISSING:
                if (!required) return null;
                throw new XmlPullParserException("Missing mandatory field in host response: " + field);
            case HOST_ERROR: throw new HostHttpResponseException(result.getInt(), text(result));
            case MALFORMED:
            default: throw new XmlPullParserException("Malformed XML in host response");
        }
    }

    static LinkedList<NvApp> apps(String xml) throws IOException, XmlPullParserException {
        ByteBuffer result = parse(xml, null);
        int type = result.getInt();
        if (type == HOST_ERROR) throw new HostHttpResponseException(result.getInt(), text(result));
        if (type != APP_LIST) throw new XmlPullParserException("Malformed application list");
        LinkedList<NvApp> list = new LinkedList<>();
        int count = result.getInt();
        for (int index = 0; index < count; index++) {
            int id = result.getInt();
            boolean hdr = result.getInt() != 0;
            list.add(new NvApp(text(result), id, hdr));
        }
        return list;
    }
}
