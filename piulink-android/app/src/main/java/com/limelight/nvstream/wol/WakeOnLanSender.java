package com.limelight.nvstream.wol;

import java.io.IOException;
import java.net.DatagramPacket;
import java.net.DatagramSocket;
import java.net.Inet4Address;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.InterfaceAddress;
import java.net.NetworkInterface;
import java.util.Enumeration;
import java.util.LinkedHashSet;
import java.util.Set;

import com.limelight.LimeLog;
import com.limelight.nvstream.http.ComputerDetails;
import com.limelight.nvstream.http.NvHTTP;

public class WakeOnLanSender {
    // These ports will always be tried as-is.
    private static final int[] STATIC_PORTS_TO_TRY = new int[] {
        7, // Standard Wake-on-LAN echo port
        9, // Standard WOL port (privileged port)
        47009, // Port opened by Moonlight Internet Hosting Tool for WoL (non-privileged port)
    };

    // These ports will be offset by the base port number (47989) to support alternate ports.
    private static final int[] DYNAMIC_PORTS_TO_TRY = new int[] {
        47998, 47999, 48000, 48002, 48010, // Ports opened by GFE
    };

    private static void sendPacketsForAddress(InetAddress address, int httpPort, DatagramSocket sock, byte[] payload) throws IOException {
        IOException lastException = null;
        boolean sentWolPacket = false;

        // Try the static ports
        for (int port : STATIC_PORTS_TO_TRY) {
            try {
                DatagramPacket dp = new DatagramPacket(payload, payload.length);
                dp.setAddress(address);
                dp.setPort(port);
                sock.send(dp);
                sentWolPacket = true;
            } catch (IOException e) {
                LimeLog.warning("WoL send failed to " + address + ":" + port + ": " + e.getMessage());
                lastException = e;
            }
        }

        // Try the dynamic ports
        for (int port : DYNAMIC_PORTS_TO_TRY) {
            int resolvedPort = (port - 47989) + httpPort;
            if (resolvedPort < 1 || resolvedPort > 65535) {
                continue;
            }
            try {
                DatagramPacket dp = new DatagramPacket(payload, payload.length);
                dp.setAddress(address);
                dp.setPort(resolvedPort);
                sock.send(dp);
                sentWolPacket = true;
            } catch (IOException e) {
                LimeLog.warning("WoL send failed to " + address + ":" + resolvedPort + ": " + e.getMessage());
                lastException = e;
            }
        }

        if (!sentWolPacket && lastException != null) {
            throw lastException;
        }
    }

    private static boolean isLanInterfaceName(String name) {
        if (name == null) {
            return false;
        }
        String lower = name.toLowerCase();
        return !lower.startsWith("tun")
                && !lower.startsWith("ppp")
                && !lower.startsWith("rmnet")
                && !lower.startsWith("ccmni")
                && !lower.startsWith("p2p");
    }

    public static void sendWolPacket(ComputerDetails computer) throws IOException {
        byte[] payload = createWolPayload(computer);
        IOException lastException = null;
        boolean sentWolPacket = false;

        Set<Integer> httpPorts = new LinkedHashSet<>();
        for (ComputerDetails.AddressTuple address : new ComputerDetails.AddressTuple[] {
                computer.localAddress, computer.remoteAddress,
                computer.manualAddress, computer.ipv6Address,
        }) {
            if (address != null && address.port > 0 && address.port <= 65535) {
                httpPorts.add(address.port);
            }
        }
        if (httpPorts.isEmpty()) {
            httpPorts.add(NvHTTP.DEFAULT_HTTP_PORT);
        }

        InetAddress limitedBroadcast = InetAddress.getByName("255.255.255.255");

        // Send directly from every active non-VPN/non-cellular local IPv4 interface
        // so subnet and limited broadcasts reach the LAN even when a TUN VPN is active.
        try {
            Enumeration<NetworkInterface> ifaces = NetworkInterface.getNetworkInterfaces();
            while (ifaces != null && ifaces.hasMoreElements()) {
                NetworkInterface iface = ifaces.nextElement();
                try {
                    if (!iface.isUp() || iface.isLoopback() || !isLanInterfaceName(iface.getName())) {
                        continue;
                    }
                    for (InterfaceAddress ifAddr : iface.getInterfaceAddresses()) {
                        InetAddress localAddr = ifAddr.getAddress();
                        if (!(localAddr instanceof Inet4Address) || localAddr.isLoopbackAddress()) {
                            continue;
                        }
                        try (DatagramSocket nicSock = new DatagramSocket(new InetSocketAddress(localAddr, 0))) {
                            nicSock.setBroadcast(true);
                            for (int httpPort : httpPorts) {
                                try {
                                    sendPacketsForAddress(limitedBroadcast, httpPort, nicSock, payload);
                                    sentWolPacket = true;
                                } catch (IOException e) {
                                    lastException = e;
                                }
                                InetAddress subnetBroadcast = ifAddr.getBroadcast();
                                if (subnetBroadcast != null && !subnetBroadcast.equals(limitedBroadcast)) {
                                    try {
                                        sendPacketsForAddress(subnetBroadcast, httpPort, nicSock, payload);
                                        sentWolPacket = true;
                                    } catch (IOException e) {
                                        lastException = e;
                                    }
                                }
                            }
                        } catch (IOException e) {
                            lastException = e;
                        }
                    }
                } catch (IOException e) {
                    lastException = e;
                }
            }
        } catch (IOException e) {
            lastException = e;
        }

        try (final DatagramSocket sock = new DatagramSocket(0)) {
            sock.setBroadcast(true);
            if (!sentWolPacket) {
                for (int httpPort : httpPorts) {
                    try {
                        sendPacketsForAddress(limitedBroadcast, httpPort, sock, payload);
                        sentWolPacket = true;
                    } catch (IOException e) {
                        lastException = e;
                    }
                }
            }
            // Try all resolved remote and local unicast addresses for router port-forwarded WoL.
            for (ComputerDetails.AddressTuple address : new ComputerDetails.AddressTuple[] {
                    computer.localAddress, computer.remoteAddress,
                    computer.manualAddress, computer.ipv6Address,
            }) {
                if (address == null || address.address == null || address.address.isEmpty()) {
                    continue;
                }
                try {
                    for (InetAddress resolvedAddress : InetAddress.getAllByName(address.address)) {
                        if (resolvedAddress.isLoopbackAddress() || resolvedAddress.isAnyLocalAddress()) {
                            continue;
                        }
                        try {
                            sendPacketsForAddress(resolvedAddress, address.port, sock, payload);
                            sentWolPacket = true;
                        } catch (IOException e) {
                            lastException = e;
                        }
                    }
                } catch (IOException e) {
                    lastException = e;
                }
            }
        }

        // Propagate the DNS resolution exception if we didn't
        // manage to get a single packet out to the host.
        if (!sentWolPacket && lastException != null) {
            throw lastException;
        }
    }

    private static byte[] macStringToBytes(String macAddress) throws IOException {
        if (macAddress == null) {
            throw new IOException("Missing MAC address");
        }
        StringBuilder hex = new StringBuilder(12);
        for (int i = 0; i < macAddress.length(); i++) {
            char ch = macAddress.charAt(i);
            if ((ch >= '0' && ch <= '9') || (ch >= 'a' && ch <= 'f') || (ch >= 'A' && ch <= 'F')) {
                hex.append(ch);
            } else if (ch != ':' && ch != '-' && ch != '.' && ch != ' ') {
                throw new IOException("Invalid MAC address");
            }
        }
        if (hex.length() != 12) {
            throw new IOException("Invalid MAC address");
        }
        byte[] macBytes = new byte[6];
        boolean nonZero = false;
        for (int i = 0; i < 6; i++) {
            int val = Integer.parseInt(hex.substring(i * 2, i * 2 + 2), 16);
            macBytes[i] = (byte) val;
            if (val != 0) {
                nonZero = true;
            }
        }
        if (!nonZero || (macBytes[0] & 1) != 0) {
            throw new IOException("Invalid MAC address");
        }
        return macBytes;
    }

    private static byte[] createWolPayload(ComputerDetails computer) throws IOException {
        byte[] payload = new byte[102];
        byte[] macAddress = macStringToBytes(computer.macAddress);
        int i;

        // 6 bytes of FF
        for (i = 0; i < 6; i++) {
            payload[i] = (byte)0xFF;
        }

        // 16 repetitions of the MAC address
        for (int j = 0; j < 16; j++) {
            System.arraycopy(macAddress, 0, payload, i, macAddress.length);
            i += macAddress.length;
        }

        return payload;
    }
}
