//! 回線の空きの推定。receiver が返す到着時刻（TWCC）から、送ってよい量を決める。
//!
//! 空いているときの遅延との差を、回線での待ち時間とみなす。待ちが増えたら、実際に通っている量より
//! 少なくして流し切る。ライブラリの GCC は遅延の変化だけを見るため、溜まったままの待ちに気づかず、
//! 画面が静止しているときの誤検知で上限が落ちると何分も戻らない。

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use rtc::interceptor::{
    BandwidthEstimator, CongestionControlBuilder, LossController, PacerBuilder, PacketReport,
    Registry, Slot, TwccSenderBuilder,
};

use crate::video::VideoControl;

const MIN_BITRATE: f64 = 500_000.0;
/// 音声2本と再送のために、映像に使わず残しておく量。
const RESERVED_BITRATE: f64 = 300_000.0;
/// まとめて送ると、そのぶんの待ちが混雑に見える。推定値のこの倍率までの速さにならして送る。
const PACING_FACTOR: f64 = 2.5;

/// 最初から上限で送ると、遅い回線では大きな待ちが溜まる。
const INITIAL_BITRATE: f64 = 6_000_000.0;

/// 通っている量を測る範囲。
const WINDOW: Duration = Duration::from_millis(500);
/// 待ち時間を測る範囲。この間の最小値を使うので、一瞬の揺らぎには反応しない。
const DELAY_WINDOW: Duration = Duration::from_millis(150);
/// 空いているときの遅延を覚えておく長さ。時計のずれと経路の変化に追従する。
const BASE_DELAY_WINDOW: Duration = Duration::from_secs(20);

/// 損失を回線の状態の目安に使うのは、待ちがこれより短いとき。
const MAX_LOSS_DELAY: f64 = 0.1;
/// これ以下の待ちなら増やす。
const LOW_DELAY: f64 = 0.02;
/// (これを超える待ち（秒）, 実際に通っている量に対して次に送る量)
const DECREASE_FACTORS: [(f64, f64); 3] = [(0.3, 0.5), (0.1, 0.7), (0.04, 0.85)];
const DECREASE_INTERVAL: Duration = Duration::from_millis(200);
/// 混雑では説明できない待ちがこれだけ続いたら、経路が変わったとみなす。
const PATH_CHANGE_TIME: Duration = Duration::from_secs(1);
/// 到着の間隔が出発よりこれだけ延びていれば、回線が詰まっている。
const CONGESTED_STRETCH: f64 = 1.3;
/// 1回に減らす下限。経路が変わった瞬間も詰まったように見えるので、一度に落としすぎない。
const MAX_DECREASE: f64 = 0.5;
/// 1秒あたりの増やし方。前に詰まった量の近くではゆっくり増やす。
const INCREASE_PER_SECOND: f64 = 1.35;
const CAREFUL_INCREASE_PER_SECOND: f64 = 1.05;
/// 前に詰まった量を覚えておく長さ。
const CEILING_LIFETIME: Duration = Duration::from_secs(15);

/// 送信の経路に組み込む。
pub fn configure(registry: Registry, video: VideoControl) -> Registry {
    let estimator = Estimator::new(video.settings().bitrate.into());
    let pacing_rate = estimator.target * PACING_FACTOR;
    registry
        .with(Slot::TwccSender, TwccSenderBuilder::new().build())
        .with(
            Slot::CongestionControl,
            CongestionControlBuilder::new(Reporting { estimator, video }).build(),
        )
        .with(
            Slot::Pacer,
            PacerBuilder::new().with_target_bitrate(pacing_rate).build(),
        )
}

/// 推定値をエンコーダに伝える。
struct Reporting {
    estimator: Estimator,
    video: VideoControl,
}

impl BandwidthEstimator for Reporting {
    fn on_reports(&mut self, now: Instant, reports: &[PacketReport]) {
        // ユーザーが選んだビットレートを超えて増やす必要はない。
        self.estimator.max = f64::from(self.video.settings().bitrate) + RESERVED_BITRATE;
        self.estimator.update(now, reports);
        self.video
            .set_available_bitrate((self.estimator.target - RESERVED_BITRATE) as u32);
    }

    /// pacer が従う速さ。
    fn target_bitrate(&self) -> f64 {
        self.estimator.target * PACING_FACTOR
    }
}

struct Estimator {
    max: f64,
    target: f64,
    delay_target: f64,
    loss: LossController,
    /// 相手の時計との差を含む遅延（秒）の基準点。
    epoch: Option<Instant>,
    /// 空いているときの遅延の候補。(出発時刻, 遅延) で、遅延は後ろほど大きい。
    base_delays: VecDeque<(Instant, f64)>,
    recent: VecDeque<PacketReport>,
    /// 前に詰まったときに通っていた量。
    ceiling: Option<f64>,
    updated_at: Option<Instant>,
    decreased_at: Option<Instant>,
    /// 混雑では説明できない待ちが始まった時刻。
    unexplained_since: Option<Instant>,
}

impl Estimator {
    fn new(video_bitrate: f64) -> Self {
        let max = video_bitrate + RESERVED_BITRATE;
        let initial = max.min(INITIAL_BITRATE);
        Self {
            max,
            target: initial,
            delay_target: initial,
            loss: LossController::new(max, MIN_BITRATE, f64::MAX),
            epoch: None,
            base_delays: VecDeque::new(),
            recent: VecDeque::new(),
            ceiling: None,
            updated_at: None,
            decreased_at: None,
            unexplained_since: None,
        }
    }

    fn update(&mut self, now: Instant, reports: &[PacketReport]) {
        if reports.is_empty() {
            return;
        }
        for report in reports {
            self.record_delay(report);
            self.recent.push_back(report.clone());
        }
        let newest = reports[reports.len() - 1].departure;
        while self
            .recent
            .front()
            .is_some_and(|old| old.departure + WINDOW < newest)
        {
            self.recent.pop_front();
        }

        let elapsed = self
            .updated_at
            .replace(now)
            .map_or(Duration::ZERO, |last| now.saturating_duration_since(last));
        let waiting = self.waiting_time();
        if let Some(waiting) = waiting {
            let factor = DECREASE_FACTORS
                .iter()
                .find(|(threshold, _)| waiting > *threshold);
            match factor {
                Some((_, factor)) => self.decrease(now, *factor),
                None => {
                    self.unexplained_since = None;
                    if waiting < LOW_DELAY {
                        self.increase(now, elapsed);
                    }
                }
            }
        }

        let lost = reports.iter().filter(|report| !report.arrived).count();
        // 待ち行列のあふれは上で扱っている。ここでは、待ちの増えない損失だけを数える。
        if waiting.is_none_or(|waiting| waiting < MAX_LOSS_DELAY) {
            self.loss.update(now, lost, reports.len());
        }
        self.target = self
            .delay_target
            .min(self.loss.target())
            .clamp(MIN_BITRATE, self.max);
        // 片方が上限を超えて増え続けると、混雑したときに下がり始めるのが遅れる。
        self.delay_target = self.delay_target.clamp(MIN_BITRATE, self.max);
        if self.loss.target() > self.max {
            self.loss = LossController::new(self.max, MIN_BITRATE, f64::MAX);
        }
    }

    fn delay_of(&self, report: &PacketReport) -> Option<f64> {
        let sent = report.departure.checked_duration_since(self.epoch?)?;
        Some(report.arrival?.as_secs_f64() - sent.as_secs_f64())
    }

    fn record_delay(&mut self, report: &PacketReport) {
        self.epoch.get_or_insert(report.departure);
        let Some(delay) = self.delay_of(report) else {
            return;
        };
        // 期間内の最小値だけがわかればよいので、これより大きい過去の値は捨てる。
        while self
            .base_delays
            .back()
            .is_some_and(|(_, old)| *old >= delay)
        {
            self.base_delays.pop_back();
        }
        self.base_delays.push_back((report.departure, delay));
        while self
            .base_delays
            .front()
            .is_some_and(|(at, _)| *at + BASE_DELAY_WINDOW < report.departure)
        {
            self.base_delays.pop_front();
        }
    }

    /// 回線で待たされている時間（秒）。
    fn waiting_time(&self) -> Option<f64> {
        // 失われたパケットの報告は先に届くことがあるので、到着したものだけで測る。
        let newest = self.recent.iter().rev().find(|r| r.arrived)?.departure;
        let current = self
            .recent
            .iter()
            .rev()
            .filter(|report| report.arrived)
            .take_while(|report| report.departure + DELAY_WINDOW >= newest)
            .filter_map(|report| self.delay_of(report))
            .reduce(f64::min)?;
        Some(current - self.base_delays.front()?.1)
    }

    fn decrease(&mut self, now: Instant, factor: f64) {
        if self
            .decreased_at
            .is_some_and(|last| now.saturating_duration_since(last) < DECREASE_INTERVAL)
        {
            return;
        }
        self.decreased_at = Some(now);
        if let Some(throughput) = self.throughput() {
            self.unexplained_since = None;
            self.ceiling = Some(throughput);
            self.delay_target =
                (throughput * factor).clamp(self.delay_target * MAX_DECREASE, self.delay_target);
            return;
        }
        // 少ししか送っておらず、詰まってもいないのに遅い。続くなら経路が変わったので、基準を取り直す。
        let since = *self.unexplained_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= PATH_CHANGE_TIME {
            self.unexplained_since = None;
            self.base_delays.clear();
        }
    }

    fn increase(&mut self, now: Instant, elapsed: Duration) {
        if self
            .decreased_at
            .is_some_and(|last| now.saturating_duration_since(last) >= CEILING_LIFETIME)
        {
            self.ceiling = None;
        }
        let per_second: f64 = match self.ceiling {
            Some(ceiling) if self.delay_target > 1.1 * ceiling => {
                // 実際に送って通ることを確かめていない量までは増やさない。
                if self.sent_bitrate() < 0.7 * self.delay_target {
                    return;
                }
                INCREASE_PER_SECOND
            }
            Some(ceiling) if self.delay_target > 0.85 * ceiling => CAREFUL_INCREASE_PER_SECOND,
            _ => INCREASE_PER_SECOND,
        };
        self.delay_target *= per_second.powf(elapsed.as_secs_f64().min(1.0));
    }

    fn sent_bitrate(&self) -> f64 {
        let bytes: usize = self.recent.iter().map(|report| report.size).sum();
        (bytes * 8) as f64 / WINDOW.as_secs_f64()
    }

    /// 回線が詰まっているときに、実際に通っている量（bps）。詰まっているとは言えなければ None。
    fn throughput(&self) -> Option<f64> {
        let mut arrived = self
            .recent
            .iter()
            .filter_map(|report| Some((report.departure, report.arrival?, report.size)));
        let (first_departure, first_arrival, _) = arrived.next()?;
        // 最初のパケットは区間の始まりを示すだけなので、量には入れない。
        let (mut departure, mut arrival, mut bytes) = (first_departure, first_arrival, 0);
        for (at, arrived_at, size) in arrived {
            departure = departure.max(at);
            arrival = arrival.max(arrived_at);
            bytes += size;
        }
        let sent_for = (departure - first_departure).as_secs_f64();
        let arrived_for = arrival.checked_sub(first_arrival)?.as_secs_f64();
        let throughput = (bytes * 8) as f64 / arrived_for;
        let is_stretched = arrived_for > sent_for * CONGESTED_STRETCH;
        let is_saturated = throughput > self.delay_target * 0.5;
        // 待ち行列が満杯になると、待ちは一定になり、あふれたぶんが失われる。
        let lost = self.recent.iter().filter(|report| !report.arrived).count();
        let is_overflowing = lost * 50 > self.recent.len();
        (arrived_for > 0.0 && (is_stretched || is_saturated || is_overflowing))
            .then_some(throughput)
    }
}

/// 時計を使わず、容量の決まった回線を通した到着時刻を計算して確かめる。
#[cfg(test)]
mod tests {
    use super::*;

    const MAX: f64 = 12_000_000.0;
    const PACKET: usize = 1200;
    const FEEDBACK_INTERVAL: Duration = Duration::from_millis(50);

    struct Link {
        estimator: Estimator,
        epoch: Instant,
        now: Duration,
        /// 回線が空く時刻。
        free_at: Duration,
        latency: Duration,
        /// これ以上待たせるパケットは捨てる。
        max_queue: Duration,
        next_id: u64,
        pending: Vec<PacketReport>,
    }

    impl Link {
        fn new() -> Self {
            Self {
                estimator: Estimator::new(MAX),
                epoch: Instant::now(),
                now: Duration::from_secs(1),
                free_at: Duration::ZERO,
                latency: Duration::from_millis(20),
                max_queue: Duration::MAX,
                next_id: 0,
                pending: vec![],
            }
        }

        /// 60fps で送り続ける。`content` は画面の動きから必要になる量で、推定値を超えては送らない。
        /// 戻り値は、その間の (推定値の平均, 回線での待ちの最大)。
        fn run(&mut self, seconds: f64, capacity: f64, content: f64) -> (f64, Duration) {
            const FRAME: Duration = Duration::from_micros(16_667);
            let (mut sum, mut max_wait) = (0.0, Duration::ZERO);
            let frames = (seconds * 60.0) as u32;
            for _ in 0..frames {
                let bitrate = content.min(self.estimator.target);
                let packets = ((bitrate / 60.0 / 8.0 / PACKET as f64).round() as u32).max(1);
                for i in 0..packets {
                    let sent = self.now + FRAME.mul_f64(0.4) * i / packets;
                    let start = self.free_at.max(sent);
                    let arrived = start - sent <= self.max_queue;
                    if arrived {
                        self.free_at =
                            start + Duration::from_secs_f64((PACKET * 8) as f64 / capacity);
                        max_wait = max_wait.max(self.free_at - sent);
                    }
                    self.pending.push(PacketReport {
                        ssrc: 1,
                        id: self.next_id,
                        rtp_sequence_number: self.next_id as u16,
                        is_twcc: true,
                        twcc_sequence_number: self.next_id as u16,
                        size: PACKET,
                        arrived,
                        departure: self.epoch + sent,
                        arrival: arrived.then_some(self.free_at + self.latency),
                        ecn: Default::default(),
                    });
                    self.next_id += 1;
                }
                let before = self.now;
                self.now += FRAME;
                if before.as_millis() / FEEDBACK_INTERVAL.as_millis()
                    != self.now.as_millis() / FEEDBACK_INTERVAL.as_millis()
                {
                    // 届いたぶんだけが報告される。
                    let now = self.now;
                    let (ready, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending)
                        .into_iter()
                        .partition(|report| report.arrival.is_none_or(|at| at <= now));
                    self.pending = rest;
                    self.estimator.update(self.epoch + self.now, &ready);
                }
                sum += self.estimator.target;
            }
            (sum / f64::from(frames), max_wait)
        }
    }

    #[test]
    fn fast_link_keeps_the_maximum() {
        let (average, _) = {
            let mut link = Link::new();
            link.run(4.0, 100e6, MAX);
            link.run(20.0, 100e6, MAX)
        };
        assert!(average > 0.98 * MAX, "{average}");
    }

    /// 画面の動きが上限の半分より少なくても、満杯の待ち行列を経路の変化と取り違えない。
    #[test]
    fn full_queue_is_not_mistaken_for_a_longer_path() {
        for content in [4e6, 5e6, MAX] {
            let mut link = Link::new();
            link.max_queue = Duration::from_millis(400);
            link.run(10.0, 100e6, content);
            link.run(5.0, 2.5e6, content);
            let (average, max_wait) = link.run(20.0, 2.5e6, content);
            assert!((1.5e6..2.7e6).contains(&average), "{content}: {average}");
            assert!(
                max_wait < Duration::from_millis(300),
                "{content}: {max_wait:?}"
            );
        }
    }

    #[test]
    fn slow_link_settles_below_capacity_with_little_delay() {
        for capacity in [2e6, 4e6, 8e6] {
            let mut link = Link::new();
            link.run(6.0, capacity, MAX);
            let (average, max_wait) = link.run(20.0, capacity, MAX);
            assert!(
                (0.6 * capacity..1.05 * capacity).contains(&average),
                "{capacity}: {average}"
            );
            assert!(
                max_wait < Duration::from_millis(400),
                "{capacity}: {max_wait:?}"
            );
        }
    }

    #[test]
    fn recovers_quickly_after_congestion() {
        let mut link = Link::new();
        link.run(10.0, 2e6, MAX);
        link.run(12.0, 100e6, MAX);
        assert!(
            link.estimator.target > 0.95 * MAX,
            "{}",
            link.estimator.target
        );
    }

    #[test]
    fn still_screen_does_not_lower_the_limit() {
        let mut link = Link::new();
        link.run(10.0, 20e6, 300_000.0);
        assert!(link.estimator.target > 0.98 * MAX);
        // 経路が変わって遅延が増えても、混雑とは扱わない。
        link.latency += Duration::from_millis(80);
        link.run(3.0, 20e6, 300_000.0);
        assert!(
            link.estimator.target > 0.98 * MAX,
            "{}",
            link.estimator.target
        );
    }

    #[test]
    fn heavy_loss_lowers_the_target() {
        let mut link = Link::new();
        link.run(1.0, 100e6, MAX);
        let mut reports: Vec<_> = link.estimator.recent.iter().cloned().collect();
        for report in reports.iter_mut().step_by(4) {
            report.arrived = false;
            report.arrival = None;
        }
        for i in 1..=10 {
            let now = link.epoch + link.now + Duration::from_millis(250) * i;
            link.estimator.update(now, &reports);
        }
        assert!(
            link.estimator.target < 0.5 * MAX,
            "{}",
            link.estimator.target
        );
    }
}
