type StripState =
  | 'normal'
  | 'esc'
  | 'escIntermediate'
  | 'csi'
  | 'osc'
  | 'oscEsc'
  | 'string'
  | 'stringEsc';

/** 单个转义序列的最大待定长度；异常流超过它就直接放弃并回到普通文本。 */
const MAX_PENDING = 8192;

/**
 * 流式剥离终端转义序列：CSI / OSC / DCS / SOS / PM / APC / 两字节 ESC。
 * 文本块可能在序列中间被切开，未完成的前缀留在实例里等下一段；
 * `flush()` 丢弃未完成前缀（它不是可读文本）。
 *
 * 保留 `\t`、`\n`、`\r`，其余 C0 控制字符与 C1 控制字符（含 DEL）去掉。
 */
export class AnsiStripper {
  private state: StripState = 'normal';
  private pending = 0;

  push(chunk: string): string {
    let out = '';

    for (let i = 0; i < chunk.length; i++) {
      const ch = chunk[i];
      const code = ch.charCodeAt(0);
      let again = true;

      // 少数非法序列结尾需要把当前字符按普通文本重新判定一次。
      while (again) {
        again = false;
        switch (this.state) {
          case 'normal':
            if (code === 0x1b) {
              this.state = 'esc';
            } else if (code === 0x9b) {
              this.state = 'csi';
            } else if (code === 0x9d) {
              this.state = 'osc';
            } else if (code === 0x90 || code === 0x98 || code === 0x9e || code === 0x9f) {
              this.state = 'string';
            } else if (code === 0x09 || code === 0x0a || code === 0x0d) {
              out += ch;
            } else if (code < 0x20 || (code >= 0x80 && code <= 0x9f) || code === 0x7f) {
              // 控制字符：丢掉
            } else {
              out += ch;
            }
            break;

          case 'esc':
            if (code === 0x5b) {
              this.state = 'csi';
            } else if (code === 0x5d) {
              this.state = 'osc';
            } else if (code === 0x50 || code === 0x58 || code === 0x5e || code === 0x5f) {
              this.state = 'string';
            } else if (code >= 0x20 && code <= 0x2f) {
              this.state = 'escIntermediate';
            } else if (code >= 0x30 && code <= 0x7e) {
              this.state = 'normal';
            } else {
              this.state = 'normal';
              again = true;
            }
            break;

          case 'escIntermediate':
            if (code >= 0x20 && code <= 0x2f) {
              // 继续中间字节
            } else if (code >= 0x30 && code <= 0x7e) {
              this.state = 'normal';
            } else {
              this.state = 'normal';
              again = true;
            }
            break;

          case 'csi':
            if (code >= 0x40 && code <= 0x7e) this.state = 'normal';
            break;

          case 'osc':
            if (code === 0x07) this.state = 'normal';
            else if (code === 0x1b) this.state = 'oscEsc';
            break;

          case 'oscEsc':
            this.state = code === 0x5c ? 'normal' : 'osc';
            break;

          case 'string':
            if (code === 0x1b) this.state = 'stringEsc';
            break;

          case 'stringEsc':
            this.state = code === 0x5c ? 'normal' : 'string';
            break;
        }
      }

      if (this.state === 'normal') {
        this.pending = 0;
      } else if (++this.pending > MAX_PENDING) {
        this.state = 'normal';
        this.pending = 0;
      }
    }

    return out;
  }

  flush(): void {
    this.state = 'normal';
    this.pending = 0;
  }
}
