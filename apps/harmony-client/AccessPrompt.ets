import { ComponentContent } from '@kit.ArkUI';
import { UI } from '../common/UI';

export class AccessDecision {
  once: boolean;
  password: string;
  constructor(once: boolean, password: string) {
    this.once = once;
    this.password = password;
  }
}
class PromptFields {
  password: string = '';
  title: string;
  finish: (answer: AccessDecision | null) => void;
  constructor(title: string, finish: (answer: AccessDecision | null) => void) {
    this.title = title;
    this.finish = finish;
  }
}
@Builder
function AccessPromptView(fields: PromptFields) {
  Column({ space: 12 }) {
    Text(fields.title).fontSize(20)
    Text('输入连接密码，或请电脑主人在被控电脑上确认。请勿按陌生客服要求远程操作。')
    TextInput({ placeholder: '连接密码' }).type(InputType.Password).maxLength(128)
      .onChange((value: string) => { fields.password = value; })
    Button('使用密码连接').onClick(() => {
      if (fields.password.length) fields.finish(new AccessDecision(false, fields.password));
    })
    Button('请求主机授权').onClick(() => fields.finish(new AccessDecision(true, '')))
    Button('取消').onClick(() => fields.finish(null))
  }.padding(24).borderRadius(16).backgroundColor($r('sys.color.ohos_id_color_dialog_bg')).width('90%')
}

export function chooseAccess(title: string): Promise<AccessDecision | null> {
  const ui = UI.get();
  return new Promise<AccessDecision | null>((resolve, reject) => {
    let closed = false;
    const fields = new PromptFields(title, (answer: AccessDecision | null) => {
      if (closed) return;
      closed = true;
      fields.password = '';
      ui.getPromptAction().closeCustomDialog(content).then(() => { content.dispose(); resolve(answer); })
        .catch((error: Error) => { content.dispose(); reject(error); });
    });
    const content: ComponentContent<PromptFields> = new ComponentContent(ui, wrapBuilder(AccessPromptView), fields);
    ui.getPromptAction().openCustomDialog(content, { autoCancel: false, onDidDisappear: () => {
      if (!closed) { closed = true; content.dispose(); resolve(null); }
    }}).catch((error: Error) => { content.dispose(); reject(error); });
  });
}
