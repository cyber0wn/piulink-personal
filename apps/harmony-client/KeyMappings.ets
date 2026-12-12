import { PreferencesUtil } from '../utils/PreferencesUtil';

const SETTINGS_KEY: string = 'piulink.hardware.keyboardMappings';

export class KeyOption {
  code: number;
  label: string;

  constructor(code: number, label: string) {
    this.code = code;
    this.label = label;
  }
}
export class KeyPair {
  from: number;
  to: number;

  constructor(from: number, to: number) {
    this.from = from;
    this.to = to;
  }
}
export class MappedKeyboardEvent {
  key: number;
  modifiers: number;
  send: boolean;

  constructor(key: number, modifiers: number, send: boolean) {
    this.key = key;
    this.modifiers = modifiers;
    this.send = send;
  }
}

export async function loadKeyMappings(): Promise<KeyPair[]> {
  try {
    const rows = JSON.parse(await PreferencesUtil.get<string>(SETTINGS_KEY, '[]')) as KeyPair[];
    if (!Array.isArray(rows)) return [];
    return rows.filter((row: KeyPair) => Number.isInteger(row.from) && row.from > 0 && row.from < 256 &&
      Number.isInteger(row.to) && row.to > 0 && row.to < 256 && row.from !== row.to);
  } catch (error) {
    return [];
  }
}

export async function saveKeyMappings(rows: KeyPair[]): Promise<void> {
  await PreferencesUtil.put(SETTINGS_KEY, JSON.stringify(rows));
}

function modifierFor(key: number): number {
  switch (key) {
    case 0x10: case 0xa0: case 0xa1: return 1;
    case 0x11: case 0xa2: case 0xa3: return 2;
    case 0x12: case 0xa4: case 0xa5: return 4;
    case 0x5b: case 0x5c: return 8;
    default: return 0;
  }
}

export class KeyboardMappingSession {
  private destinations: Map<number, number> = new Map();
  private held: Map<number, number> = new Map();
  private owners: Map<number, number> = new Map();

  constructor(rows: KeyPair[]) {
    rows.forEach((row: KeyPair) => this.destinations.set(row.from, row.to));
  }

  clearHeld(): void {
    this.held.clear();
    this.owners.clear();
  }

  translate(source: number, down: boolean, modifiers: number): MappedKeyboardEvent {
    if (this.destinations.size === 0) return new MappedKeyboardEvent(source, modifiers, true);
    const previous = this.held.get(source);
    if (down === (previous !== undefined)) return new MappedKeyboardEvent(source, modifiers, false);
    const target = previous ?? this.destinations.get(source) ?? source;
    const owners = this.owners.get(target) ?? 0;
    if (down) {
      this.held.set(source, target);
      this.owners.set(target, owners + 1);
    } else {
      this.held.delete(source);
      if (owners === 1) this.owners.delete(target);
      else this.owners.set(target, owners - 1);
    }
    let physical: number = modifierFor(source);
    let remote: number = 0;
    this.held.forEach((to: number, from: number) => {
      physical |= modifierFor(from);
      remote |= modifierFor(to);
    });
    return new MappedKeyboardEvent(target, (modifiers & ~physical) | remote, down ? owners === 0 : owners === 1);
  }
}
