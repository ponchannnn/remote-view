// 設定欄に出す選択肢。DOM に依存しない。

const HEIGHTS = [2160, 1440, 1080, 720, 480];
const FPS = [15, 30, 60, 120];
const MBPS = [2, 5, 8, 12, 20, 30, 50];
const CODECS = [
  ['h264', 'H.264（標準）'],
  ['vp8', 'VP8（送信側の CPU を使います）'],
  ['vp9', 'VP9（送信側の CPU を使います）'],
];

/** モニタと同じ大きさと、縦横比を保って縮小した大きさ。 */
export function sizeOptions({ width, height }) {
  const native = { value: `${width}x${height}`, label: `${width}×${height}（等倍）` };
  const scaled = HEIGHTS.filter((h) => h < height).map((h) => {
    const w = 2 * Math.round((width * h) / height / 2);
    return { value: `${w}x${h}`, label: `${w}×${h}` };
  });
  return [native, ...scaled];
}

/** config-state と一覧から、項目ごとの { options, value } を作る。 */
export function buildFields(state, monitors, { outputs, inputs }) {
  const monitor = monitors.find(({ id }) => id === state.monitor) ?? state;
  const field = (value, options, missingLabel) => ({
    value,
    // 一覧にない値が適用されていても、正しく表示する。
    options: options.some((option) => option.value === value)
      ? options
      : [...options, { value, label: missingLabel }],
  });
  const audio = (value, devices) =>
    field(
      value,
      [
        { value: 'default', label: '既定のデバイス' },
        ...devices.map(({ id, name }) => ({ value: id, label: name })),
        { value: 'off', label: 'OFF' },
      ],
      '取り外されたデバイス',
    );

  return {
    monitor: field(
      state.monitor,
      monitors.map(({ id, name, primary }) => ({
        value: id,
        label: primary ? `${name}（メイン）` : name,
      })),
      state.monitor,
    ),
    size: field(
      `${state.width}x${state.height}`,
      sizeOptions(monitor),
      `${state.width}×${state.height}`,
    ),
    fps: field(
      String(state.fps),
      FPS.map((fps) => ({ value: String(fps), label: `${fps} fps` })),
      `${state.fps} fps`,
    ),
    bitrate: field(
      String(state.bitrate),
      MBPS.map((mbps) => ({ value: String(mbps * 1_000_000), label: `${mbps} Mbps` })),
      `${state.bitrate / 1_000_000} Mbps`,
    ),
    codec: field(
      state.codec,
      CODECS.map(([value, label]) => ({ value, label })),
      state.codec,
    ),
    systemAudio: audio(state.systemAudio, outputs),
    mic: audio(state.mic, inputs),
  };
}

/** 変更された項目を set-config のフィールドにする。 */
export function toChange(name, value) {
  switch (name) {
    case 'size': {
      const [width, height] = value.split('x').map(Number);
      return { width, height };
    }
    case 'fps':
    case 'bitrate':
      return { [name]: Number(value) };
    default:
      return { [name]: value };
  }
}
