from pathlib import Path
import shutil
import sys

source = Path(sys.argv[1])
port = Path(__file__).resolve().parent
shared = port.parents[1] / "packages/client-core/key-mapping"

def replace(path, old, new, count=1):
    p = source / "Limelight" / path
    data = p.read_bytes()
    eol = "\r\n" if b"\r\n" in data else "\n"
    old = old.replace("\n", eol).encode()
    new = new.replace("\n", eol).encode()
    if data.count(old) != count:
        raise ValueError(f"Unexpected iOS key mapping integration in {path}")
    p.write_bytes(data.replace(old, new))

for name in ("PLKeyMappings.h", "PLKeyMappings.m"):
    shutil.copyfile(port / name, source / "Limelight" / name)
for name in ("KeyMapping.h", "KeyCatalog.inc"):
    shutil.copyfile(shared / name, source / "Limelight" / name)

replace("Input/KeyboardSupport.m", "#include <Limelight.h>", """#include <Limelight.h>
#if !TARGET_OS_TV
#import "../PLKeyMappings.h"
#else
#define PLSendMappedKey LiSendKeyboardEvent
#endif""")
replace("Input/KeyboardSupport.m", "LiSendKeyboardEvent(0x8000 | keyCode,", "PLSendMappedKey(0x8000 | keyCode,", 2)
replace("Input/StreamView.m", '#import "KeyboardSupport.h"', """#import "KeyboardSupport.h"
#if !TARGET_OS_TV
#import "../PLKeyMappings.h"
#endif""")
replace("Input/StreamView.m", "config:(StreamConfiguration*)streamConfig {", """config:(StreamConfiguration*)streamConfig {
#if !TARGET_OS_TV
    PLLoadHardwareKeyMappings();
#endif""")
replace("Input/StreamView.m", "- (void)touchesEnded:(NSSet *)touches withEvent:(UIEvent *)event {", """- (void)pressesCancelled:(NSSet<UIPress *> *)presses withEvent:(UIPressesEvent *)event {
    [self pressesEnded:presses withEvent:event];
}

- (void)touchesEnded:(NSSet *)touches withEvent:(UIEvent *)event {""")
replace("ViewControllers/SettingsViewController.m", '#import "SettingsViewController.h"', """#import "SettingsViewController.h"
#if !TARGET_OS_TV
#import "../PLKeyMappings.h"
#endif""")
replace("ViewControllers/SettingsViewController.m", "    NSInteger _bitrate;", """    NSInteger _bitrate;
#if !TARGET_OS_TV
    UIButton *_mappingButton;
#endif""")
replace("ViewControllers/SettingsViewController.m", "    // Add a bit of padding", """#if !TARGET_OS_TV
    _mappingButton.frame = CGRectMake(20, highestViewY + 8, MAX(0, self.scrollView.bounds.size.width - 40), 48);
    highestViewY = CGRectGetMaxY(_mappingButton.frame);
#endif
    // Add a bit of padding""")
replace("ViewControllers/SettingsViewController.m", "    [super viewDidLoad];", """    [super viewDidLoad];
#if !TARGET_OS_TV
    _mappingButton = [UIButton buttonWithType:UIButtonTypeSystem];
    [_mappingButton setTitle:@"键盘按键映射" forState:UIControlStateNormal];
    _mappingButton.accessibilityIdentifier = @"piulink.keyMappings.open";
    [_mappingButton addTarget:self action:@selector(showHardwareKeyMappings) forControlEvents:UIControlEventTouchUpInside];
    [self.scrollView addSubview:_mappingButton];
#endif""")
replace("ViewControllers/SettingsViewController.m", "- (void)viewDidLoad {", """#if !TARGET_OS_TV
- (void)showHardwareKeyMappings { PLShowKeyMappings(self); }
#endif

- (void)viewDidLoad {""")
