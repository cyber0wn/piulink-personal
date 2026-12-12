# Don't obfuscate code
-dontobfuscate

# Our code
-keep class com.limelight.binding.input.evdev.* {*;}

# Moonlight common
-keep class com.limelight.nvstream.jni.* {*;}

# Okio
-keep class sun.misc.Unsafe {*;}
-dontwarn java.nio.file.*
-dontwarn org.codehaus.mojo.animal_sniffer.IgnoreJRERequirement
-dontwarn okio.**

# GameStream client identity generation and Rust JNI bridges call these entries directly.
-keepclasseswithmembernames class com.limelight.binding.crypto.AndroidCryptoProvider { native <methods>; }
-keepclasseswithmembernames class com.limelight.binding.input.touch.RelativeTouchContext { native <methods>; }
-keepclasseswithmembernames class com.limelight.nvstream.http.HostXml { native <methods>; }
-keepclasseswithmembernames class com.limelight.nvstream.jni.AndroidSessionDisplayPolicy { native <methods>; }
-keepclasseswithmembernames class com.limelight.piulink.NativeTunnel { native <methods>; }

-dontwarn javax.naming.**

# jMDNS
-dontwarn javax.jmdns.impl.DNSCache
-dontwarn org.slf4j.**

# JSch chooses cryptographic implementations by class name; the terminal bridge is called from JS.
-keep class com.jcraft.jsch.** { *; }
-keepclassmembers class * { @android.webkit.JavascriptInterface <methods>; }

# mwiede/JSch also ships optional desktop integrations that are unavailable and unused on Android.
-dontwarn com.sun.jna.**
-dontwarn org.apache.logging.log4j.**
-dontwarn org.ietf.jgss.**
-dontwarn org.newsclub.net.unix.**
