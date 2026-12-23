// 視聴中の設定欄。表示は常に、送信側で実際に適用されている状態に合わせる。

import { buildFields, toChange } from './stream-options.js';

const VOLUME_KEYS = { systemVolume: 'system-volume', micVolume: 'mic-volume' };

export class StreamSettings {
  #form;
  #errorOutput;
  #send;
  #state = null;
  #monitors = [];
  #audioDevices = { outputs: [], inputs: [] };
  // 応答待ちの最後の要求。古い状態で選択を巻き戻さないために使う。
  #pendingId = null;

  constructor({ form, errorOutput, systemPlayer, micPlayer, send }) {
    this.#form = form;
    this.#errorOutput = errorOutput;
    this.#send = send;
    this.#bindVolume('systemVolume', systemPlayer);
    this.#bindVolume('micVolume', micPlayer);
    form.addEventListener('submit', (event) => event.preventDefault());
    form.addEventListener('change', ({ target }) => {
      if (target instanceof HTMLSelectElement) this.#request(target.name, target.value);
    });
  }

  receive(message) {
    switch (message.type) {
      case 'monitor-list':
        this.#monitors = message.monitors;
        break;
      case 'audio-device-list':
        this.#audioDevices = { outputs: message.outputs, inputs: message.inputs };
        break;
      case 'config-state':
        this.#state = message;
        if (message.requestId && message.requestId === this.#pendingId) {
          this.#pendingId = null;
          this.#errorOutput.textContent = message.error
            ? `変更できませんでした：${message.error}`
            : '';
        }
        break;
      default:
        return;
    }
    if (this.#state && !this.#pendingId) this.#render();
  }

  reset() {
    this.#state = null;
    this.#pendingId = null;
    this.#errorOutput.textContent = '';
  }

  #request(name, value) {
    this.#pendingId = crypto.randomUUID();
    this.#errorOutput.textContent = '';
    this.#send({ type: 'set-config', requestId: this.#pendingId, ...toChange(name, value) });
  }

  #render() {
    const fields = buildFields(this.#state, this.#monitors, this.#audioDevices);
    for (const [name, { options, value }] of Object.entries(fields)) {
      const select = this.#form.elements[name];
      const current = [...select.options].map((option) => [option.value, option.label]);
      const next = options.map((option) => [option.value, option.label]);
      // 開いている選択欄が閉じないよう、変わったときだけ作り直す。
      if (JSON.stringify(current) !== JSON.stringify(next)) {
        select.replaceChildren(...options.map(({ value, label }) => new Option(label, value)));
      }
      select.value = value;
    }
  }

  // 音量は受信側だけの設定で、次回の視聴にも引き継ぐ。
  #bindVolume(name, player) {
    const input = this.#form.elements[name];
    input.value = localStorage.getItem(VOLUME_KEYS[name]) ?? '1';
    player.volume = Number(input.value);
    input.addEventListener('input', () => {
      player.volume = Number(input.value);
      localStorage.setItem(VOLUME_KEYS[name], input.value);
    });
  }
}
