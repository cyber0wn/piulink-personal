import { KeyOption, KeyPair, loadKeyMappings, saveKeyMappings } from '../service/KeyMappings';
import { keyboardCatalog } from '../service/KeyMappingCatalog';

@Component
struct KeyMappingPage {
  @State private rows: KeyPair[] = [];
  @State private editing: boolean = false;
  @State private original: number = 0;
  @State private source: number = 0;
  @State private target: number = 0;
  @State private picker: number = 0;
  @State private query: string = '';
  @State private error: string = '';
  @State private busy: boolean = false;

  aboutToAppear(): void {
    this.busy = true;
    loadKeyMappings().then((rows: KeyPair[]) => {
      this.rows = rows;
      this.busy = false;
    });
  }

  private label(code: number): string {
    return keyboardCatalog.find((key: KeyOption) => key.code === code)?.label ?? '选择按键';
  }

  private start(from: number, to: number): void {
    this.original = from;
    this.source = from;
    this.target = to;
    this.picker = 0;
    this.error = '';
    this.editing = true;
  }

  private openPicker(which: number): void {
    this.query = '';
    this.picker = which;
  }

  private select(code: number): void {
    if (this.picker === 1) this.source = code;
    else this.target = code;
    this.picker = 0;
  }

  private async persist(rows: KeyPair[]): Promise<void> {
    this.busy = true;
    try {
      await saveKeyMappings(rows);
      this.rows = rows;
      this.editing = false;
    } catch (error) {
      this.error = '无法保存映射';
    } finally {
      this.busy = false;
    }
  }

  private save(): void {
    if (this.source === 0 || this.target === 0 || this.source === this.target) {
      this.error = '请选择两个不同的按键';
      return;
    }
    const rows = this.rows.filter((row: KeyPair) => row.from !== this.original);
    if (rows.some((row: KeyPair) => row.from === this.source)) {
      this.error = '这个本地按键已有映射，请编辑对应项';
      return;
    }
    rows.push(new KeyPair(this.source, this.target));
    this.persist(rows);
  }

  build() {
    NavDestination() {
      Column({ space: 14 }) {
        if (this.picker !== 0) {
          Row({ space: 12 }) {
            Text(this.picker === 1 ? '本地按键' : '远端按键').fontSize(18).layoutWeight(1)
            Button('返回').onClick(() => { this.picker = 0; })
          }.width('100%')
          TextInput({ text: this.query, placeholder: '搜索按键，如 A、F24 或 Numpad' })
            .onChange((value: string) => { this.query = value; })
          List({ space: 6 }) {
            ForEach(keyboardCatalog.filter((key: KeyOption) =>
              key.label.toLowerCase().includes(this.query.trim().toLowerCase())), (key: KeyOption) => {
              ListItem() {
                Button(key.label).width('100%').onClick(() => { this.select(key.code); })
              }
            }, (key: KeyOption) => key.code.toString())
          }.layoutWeight(1).width('100%')
        } else if (this.editing) {
          Text(this.original === 0 ? '新增映射' : '编辑映射').fontSize(20).fontWeight(FontWeight.Medium)
          Text('本地按键')
          Button(this.label(this.source)).width('100%').onClick(() => { this.openPicker(1); })
          Text('远端按键')
          Button(this.label(this.target)).width('100%').onClick(() => { this.openPicker(2); })
          if (this.error !== '') { Text(this.error) }
          Row({ space: 10 }) {
            if (this.original !== 0) {
              Button('删除').enabled(!this.busy).onClick(() => {
                this.persist(this.rows.filter((row: KeyPair) => row.from !== this.original));
              })
            }
            Button('取消').enabled(!this.busy).onClick(() => { this.editing = false; })
            Button('保存').enabled(!this.busy).onClick(() => { this.save(); })
          }
        } else {
          Text('左边是本地按键，右边是发送到远端的按键。重新连接串流后生效。')
            .fontSize(14).opacity(0.75)
          if (!this.busy && this.rows.length === 0) { Text('还没有映射') }
          List({ space: 8 }) {
            ForEach(this.rows, (row: KeyPair) => {
              ListItem() {
                Button(this.label(row.from) + '   →   ' + this.label(row.to)).width('100%')
                  .onClick(() => { this.start(row.from, row.to); })
              }
            }, (row: KeyPair) => row.from.toString() + ':' + row.to.toString())
          }.layoutWeight(1).width('100%')
          Button('新增映射').enabled(!this.busy).width('100%').onClick(() => { this.start(0, 0); })
        }
      }.alignItems(HorizontalAlign.Start).padding(20).height('100%').width('100%')
    }.title('键盘按键映射')
    .onBackPressed((): boolean => {
      if (this.picker !== 0) { this.picker = 0; return true; }
      if (this.editing && !this.busy) { this.editing = false; return true; }
      return this.busy;
    })
  }
}

@Builder
export function KeyMappingPageBuilder() { KeyMappingPage() }
