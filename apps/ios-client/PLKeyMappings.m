#import "PLKeyMappings.h"
#include "KeyMapping.h"
#import "PLStreamEngine.h"

static NSString *const PLMappingKey = @"PiuLinkHardwareKeyMappings";
static PLKeyMapping hardwareMap;

static NSDictionary<NSNumber *, NSString *> *PLKeyNames(void) {
    return @{
#define PL_KEY(code, label) @code: @label,
#include "KeyCatalog.inc"
#undef PL_KEY
    };
}

static NSDictionary<NSString *, NSNumber *> *PLSavedMappings(void) {
    return [NSUserDefaults.standardUserDefaults dictionaryForKey:PLMappingKey] ?: @{};
}

void PLLoadHardwareKeyMappings(void) {
    memset(&hardwareMap, 0, sizeof(hardwareMap));
    NSDictionary *names = PLKeyNames();
    [PLSavedMappings() enumerateKeysAndObjectsUsingBlock:^(NSString *source, NSNumber *target, BOOL *stop) {
        if (names[@(source.intValue)] && names[target]) pl_key_mapping_set(&hardwareMap, source.intValue, target.intValue);
    }];
}

void PLSendMappedKey(short key, char action, char modifiers) {
    PLMappedKey event = pl_key_mapping_event(&hardwareMap, (uint8_t)key, action == KEY_ACTION_DOWN, modifiers, 0);
    if (event.send) PLSendKeyboardEvent2(0x8000 | event.key, action, event.modifiers, event.flags);
}

@interface PLKeyPicker : UITableViewController <UISearchResultsUpdating>
@property(nonatomic, copy) void (^chosen)(NSNumber *);
@property(nonatomic, copy) NSArray<NSNumber *> *keys;
@property(nonatomic, copy) NSDictionary<NSNumber *, NSString *> *names;
@end

@implementation PLKeyPicker
- (void)viewDidLoad {
    [super viewDidLoad];
    self.names = PLKeyNames();
    UISearchController *search = [[UISearchController alloc] initWithSearchResultsController:nil];
    search.obscuresBackgroundDuringPresentation = NO;
    search.searchResultsUpdater = self;
    search.searchBar.placeholder = @"搜索按键";
    self.navigationItem.searchController = search;
    self.navigationItem.hidesSearchBarWhenScrolling = NO;
    self.definesPresentationContext = YES;
    [self updateSearchResultsForSearchController:search];
}
- (void)updateSearchResultsForSearchController:(UISearchController *)search {
    NSString *query = [search.searchBar.text stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    NSArray *sorted = [self.names.allKeys sortedArrayUsingSelector:@selector(compare:)];
    self.keys = [sorted filteredArrayUsingPredicate:[NSPredicate predicateWithBlock:^BOOL(id code, NSDictionary *bindings) {
        return !query.length || [self.names[code] localizedCaseInsensitiveContainsString:query];
    }]];
    [self.tableView reloadData];
}
- (NSInteger)tableView:(UITableView *)table numberOfRowsInSection:(NSInteger)section { return self.keys.count; }
- (UITableViewCell *)tableView:(UITableView *)table cellForRowAtIndexPath:(NSIndexPath *)indexPath {
    UITableViewCell *cell = [table dequeueReusableCellWithIdentifier:@"key"] ?:
        [[UITableViewCell alloc] initWithStyle:UITableViewCellStyleDefault reuseIdentifier:@"key"];
    cell.textLabel.text = self.names[self.keys[indexPath.row]];
    return cell;
}
- (void)tableView:(UITableView *)table didSelectRowAtIndexPath:(NSIndexPath *)indexPath {
    NSNumber *key = self.keys[indexPath.row];
    self.navigationItem.searchController.active = NO;
    self.chosen(key);
}
@end

@interface PLMappingList : UITableViewController
@property(nonatomic, strong) NSMutableDictionary<NSString *, NSNumber *> *mappings;
@property(nonatomic, strong) NSArray<NSString *> *sources;
@end

@implementation PLMappingList
- (void)viewDidLoad {
    [super viewDidLoad];
    self.title = @"键盘按键映射";
    self.navigationItem.leftBarButtonItem = [[UIBarButtonItem alloc] initWithBarButtonSystemItem:UIBarButtonSystemItemDone
        target:self action:@selector(close)];
    self.navigationItem.leftBarButtonItem.accessibilityIdentifier = @"piulink.keyMappings.done";
    self.navigationItem.rightBarButtonItem = [[UIBarButtonItem alloc] initWithBarButtonSystemItem:UIBarButtonSystemItemAdd
        target:self action:@selector(add)];
    self.navigationItem.rightBarButtonItem.accessibilityIdentifier = @"piulink.keyMappings.add";
    self.mappings = [PLSavedMappings() mutableCopy];
    [self refresh];
}
- (void)close { [self dismissViewControllerAnimated:YES completion:nil]; }
- (void)refresh {
    self.sources = [self.mappings.allKeys sortedArrayUsingComparator:^NSComparisonResult(NSString *left, NSString *right) {
        return [@(left.intValue) compare:@(right.intValue)];
    }];
    self.navigationItem.prompt = self.sources.count ? @"重新连接串流后生效" : @"点右上角添加第一条映射";
    [self.tableView reloadData];
}
- (void)persist {
    [NSUserDefaults.standardUserDefaults setObject:self.mappings forKey:PLMappingKey];
    [self refresh];
}
- (void)pick:(NSString *)title chosen:(void (^)(NSNumber *))chosen {
    PLKeyPicker *picker = [[PLKeyPicker alloc] initWithStyle:UITableViewStyleGrouped];
    picker.title = title;
    picker.chosen = chosen;
    [self.navigationController pushViewController:picker animated:YES];
}
- (void)add { [self editSource:nil]; }
- (void)editSource:(NSString *)oldSource {
    __weak typeof(self) weakSelf = self;
    [self pick:@"选择本地按键" chosen:^(NSNumber *source) {
        PLMappingList *list = weakSelf;
        NSString *key = source.stringValue;
        if (list.mappings[key] && ![key isEqual:oldSource]) {
            [list showError:@"这个本地按键已有映射，请在列表中编辑。"];
            return;
        }
        [list pick:@"选择远端按键" chosen:^(NSNumber *target) {
            PLMappingList *editor = weakSelf;
            if ([source isEqual:target]) {
                [editor showError:@"请选择不同的本地和远端按键。"];
                return;
            }
            if (oldSource) [editor.mappings removeObjectForKey:oldSource];
            editor.mappings[key] = target;
            [editor persist];
            [editor.navigationController popToRootViewControllerAnimated:YES];
        }];
    }];
}
- (void)showError:(NSString *)message {
    UIAlertController *notice = [UIAlertController alertControllerWithTitle:nil message:message preferredStyle:UIAlertControllerStyleAlert];
    [notice addAction:[UIAlertAction actionWithTitle:@"确定" style:UIAlertActionStyleDefault handler:nil]];
    [self.navigationController.topViewController presentViewController:notice animated:YES completion:nil];
}
- (NSInteger)tableView:(UITableView *)table numberOfRowsInSection:(NSInteger)section { return self.sources.count; }
- (UITableViewCell *)tableView:(UITableView *)table cellForRowAtIndexPath:(NSIndexPath *)indexPath {
    UITableViewCell *cell = [table dequeueReusableCellWithIdentifier:@"mapping"] ?:
        [[UITableViewCell alloc] initWithStyle:UITableViewCellStyleValue1 reuseIdentifier:@"mapping"];
    NSString *key = self.sources[indexPath.row];
    NSDictionary *names = PLKeyNames();
    cell.textLabel.text = names[@(key.intValue)];
    cell.detailTextLabel.text = [@"→  " stringByAppendingString:names[self.mappings[key]] ?: @""];
    cell.accessoryType = UITableViewCellAccessoryDisclosureIndicator;
    return cell;
}
- (void)tableView:(UITableView *)table didSelectRowAtIndexPath:(NSIndexPath *)indexPath {
    [table deselectRowAtIndexPath:indexPath animated:YES];
    [self editSource:self.sources[indexPath.row]];
}
- (void)tableView:(UITableView *)table commitEditingStyle:(UITableViewCellEditingStyle)style forRowAtIndexPath:(NSIndexPath *)indexPath {
    if (style == UITableViewCellEditingStyleDelete) {
        [self.mappings removeObjectForKey:self.sources[indexPath.row]];
        [self persist];
    }
}
@end

void PLShowKeyMappings(UIViewController *presenter) {
    PLMappingList *list = [[PLMappingList alloc] initWithStyle:UITableViewStyleGrouped];
    UINavigationController *navigation = [[UINavigationController alloc] initWithRootViewController:list];
    [presenter presentViewController:navigation animated:YES completion:nil];
}
