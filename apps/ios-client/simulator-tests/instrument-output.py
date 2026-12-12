"""Add a bounded audio measurement to the disposable Simulator build only."""
from pathlib import Path
import sys

p = Path(sys.argv[1]) / "Limelight/Stream/Connection.m"
source = p.read_text()
anchor = 'Log(LOG_E, @"Failed to queue audio sample: %s\\n", SDL_GetError());\n        }'
assert source.count(anchor) == 1
source = source.replace(anchor, anchor + ''' else {
#if TARGET_OS_SIMULATOR
            // This source exists only inside the temporary UI-test checkout.
            static FILE *samples;
            static size_t framesWritten;
            static BOOL qaNonSilentCompatibilityAudio;
            if (!qaNonSilentCompatibilityAudio && getenv("PIULINK_QA_RUN")) {
                for (int sample = 0; sample < decodeLen * audioConfig.channelCount; sample++) {
                    if (((const int16_t *)audioBuffer)[sample] != 0) { qaNonSilentCompatibilityAudio = YES; break; }
                }
            }
            // QA compatibility audio observed.
            if (getenv("PIULINK_QA_AUDIO") && SDL_GetAudioDeviceStatus(audioDevice) == SDL_AUDIO_PLAYING &&
                framesWritten < (size_t)audioConfig.sampleRate * 45) {
                if (samples == NULL) {
                    NSString *directory = NSSearchPathForDirectoriesInDomains(NSCachesDirectory, NSUserDomainMask, YES).firstObject;
                    NSString *path = [directory stringByAppendingPathComponent:@"qa-played.s16"];
                    samples = fopen(path.fileSystemRepresentation, "wb");
                    NSString *format = [NSString stringWithFormat:@"%d %d", audioConfig.sampleRate, audioConfig.channelCount];
                    [format writeToFile:[directory stringByAppendingPathComponent:@"qa-played.format"]
                            atomically:YES encoding:NSUTF8StringEncoding error:nil];
                }
                if (samples != NULL) {
                    fwrite(audioBuffer, sizeof(short) * audioConfig.channelCount, decodeLen, samples);
                    framesWritten += decodeLen;
                    if (framesWritten % (audioConfig.sampleRate / 2) < (size_t)decodeLen) fflush(samples);
                }
            }
#endif
        }''')
p.write_text(source)

# The protected Host test verifies each new run without recording the simulated desktop or audio.
def mark_once(path, anchor, name, condition):
    source = path.read_text()
    if source.count(anchor) != 1:
        raise ValueError(f"Could not locate media callback in {path}")
    flag = "qaMarked" + name.capitalize()
    code = """
#if TARGET_OS_SIMULATOR
    static BOOL FLAG;
    if (!FLAG && CONDITION) {
        NSString *run = NSProcessInfo.processInfo.environment[@"PIULINK_QA_RUN"];
        if ([[NSUUID alloc] initWithUUIDString:run ?: @""]) {
            NSString *cache = NSSearchPathForDirectoriesInDomains(NSCachesDirectory, NSUserDomainMask, YES).firstObject;
            NSString *file = [NSString stringWithFormat:@"qa-%@-NAME", run];
            FLAG = [NSData.data writeToFile:[cache stringByAppendingPathComponent:file] atomically:YES];
        }
    }
#endif
""".replace("FLAG", flag).replace("NAME", name).replace("CONDITION", condition)
    path.write_text(source.replace(anchor, anchor + code))


stream = Path(sys.argv[1]) / "Limelight/Stream"
mark_once(stream / "Connection.m", "    queuedRustAudio = true;", "audio", "queuedNonSilentRustAudio")
mark_once(stream / "VideoDecoderRenderer.m", "    [self->displayLayer enqueueSampleBuffer:sampleBuffer];", "video",
          "du->frameType == FRAME_TYPE_IDR")

mark_once(stream / "Connection.m", "            // QA compatibility audio observed.", "audio", "qaNonSilentCompatibilityAudio")

# The Simulator has no Secure Enclave. Give this QA process a real P-256 signing key across challenge retries.
signer = Path(sys.argv[1]) / "Limelight/PLAppleDeviceKey.m"
text = signer.read_text()
anchor = "- (BOOL)open:(NSError **)error {\n    if (_key) return YES;"
assert text.count(anchor) == 1
text = text.replace(anchor, anchor + '''
#if TARGET_OS_SIMULATOR
    if (getenv("PIULINK_QA_RUN")) {
        static SecKeyRef fixtureKey;
        static dispatch_once_t once;
        dispatch_once(&once, ^{
            NSDictionary *settings = @{
                (__bridge id)kSecAttrKeyType: (__bridge id)kSecAttrKeyTypeECSECPrimeRandom,
                (__bridge id)kSecAttrKeySizeInBits: @256
            };
            fixtureKey = SecKeyCreateRandomKey((__bridge CFDictionaryRef)settings, NULL);
        });
        if (fixtureKey) _key = (SecKeyRef)CFRetain(fixtureKey);
        return _key != NULL;
    }
#endif
''')
signer.write_text(text)
