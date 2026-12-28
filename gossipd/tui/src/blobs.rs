//! Everyone as a soft blob. Whoever talks is drawn together and bumps, and
//! nobody else ever touches, so that a touch can be relied on. Only where
//! things are and how they move: no drawing, no waiting. One unit is a
//! character across and half a character down.
//!
//! `gossip-blobs.el` does the same for Emacs; keep the two alike.

/// Distances from a blob's middle to its edge, all the way round.
pub const RING: usize = 40;
/// How long two count as talking after a message between them.
pub const TALK: f64 = 8.0;
/// How long a message lights up who gets it.
pub const HIT: f64 = 0.5;
/// Motion ends this long after its last cause, whatever happens.
const CALM: f64 = 12.0;
const STEP: f64 = 1.0 / 60.0;
/// Between the edges of two who talk, and of two who don't.
pub const TOUCH: f32 = 0.9;
pub const APART: f32 = 2.4;

/// Somebody to show. `here`: on this computer.
#[derive(Clone, Debug, PartialEq)]
pub struct Who {
    pub id: String,
    pub agent: bool,
    pub here: bool,
    /// The person's group it is in.
    pub group: Option<String>,
}

/// Where those live who belong together: a group, or else all others here,
/// or all others elsewhere.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Area {
    pub group: Option<String>,
    pub here: bool,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    n: usize,
}

/// Between a group's outline and those in it.
const RIM: f32 = 1.6;

impl Area {
    /// How many columns its blobs are in, and the room for each.
    fn grid(&self) -> (usize, f32) {
        let rim = if self.group.is_some() { 2.0 * RIM } else { 0.0 };
        let fits = |cols: usize| ((self.w - rim) / cols as f32).min((self.h - rim) / self.n.div_ceil(cols) as f32);
        (1..=self.n).max_by(|a, b| fits(*a).total_cmp(&fits(*b))).map_or((1, f32::INFINITY), |cols| (cols, fits(cols)))
    }

    /// Give each of `all` a share of this, in order.
    fn divide(&self, all: &mut [Area]) {
        if let [one] = all {
            (one.x, one.y, one.w, one.h) = (self.x, self.y, self.w, self.h);
            return;
        }
        let total: usize = all.iter().map(|a| a.n).sum();
        let first = |at: usize| all[..at].iter().map(|a| a.n).sum::<usize>();
        let Some(at) = (1..all.len()).min_by_key(|at| (2 * first(*at)).abs_diff(total)) else { return };
        let share = (first(at) as f32 / total as f32).clamp(0.3, 0.7);
        let (a, b) = all.split_at_mut(at);
        let (mut one, mut two) = (self.clone(), self.clone());
        if self.w >= self.h {
            one.w *= share;
            (two.x, two.w) = (self.x + one.w, self.w - one.w);
        } else {
            one.h *= share;
            (two.y, two.h) = (self.y + one.h, self.h - one.h);
        }
        one.divide(a);
        two.divide(b);
    }
}

pub struct Blob {
    pub id: String,
    pub agent: bool,
    pub x: f32,
    pub y: f32,
    pub size: f32,
    pub ring: [f32; RING],
    /// Where to look: at whom it talks to.
    pub look: (f32, f32),
    /// When a message last got here.
    pub hit: f64,
    v: (f32, f32),
    swell: [f32; RING],
    limit: [f32; RING],
    home: (f32, f32),
    /// Which area that is in.
    area: usize,
    /// Its size when it is not slipping past others, and since when it can't
    /// get home, or (below zero) is slipping.
    full: f32,
    stuck: f32,
}

struct Talk {
    from: String,
    to: String,
    at: f64,
    /// Where to meet, if the user said so.
    place: Option<(f32, f32)>,
}

/// The group of each blob that talks, and which two wrote to each other.
struct Bonds {
    group: Vec<Option<usize>>,
    pairs: Vec<(usize, usize)>,
}

impl Bonds {
    fn talk(&self, i: usize, j: usize) -> bool {
        self.pairs.contains(&(i.min(j), i.max(j)))
    }

    fn gap(&self, i: usize, j: usize) -> f32 {
        if self.talk(i, j) { TOUCH } else { APART }
    }
}

#[derive(Default)]
pub struct Tank {
    pub blobs: Vec<Blob>,
    pub w: f32,
    pub h: f32,
    pub areas: Vec<Area>,
    /// No motion: everyone is where they would end up.
    pub still: bool,
    pub chosen: Vec<String>,
    /// Where the chosen gather.
    hold: (f32, f32),
    /// Without motion: somebody has to be put elsewhere.
    dirty: bool,
    /// One that hangs on the mouse.
    grab: Option<(String, f32, f32)>,
    talks: Vec<Talk>,
    time: f64,
    until: f64,
    quiet: u32,
}

/// The direction of each point of a ring.
fn angles() -> &'static [(f32, f32); RING] {
    static ALL: std::sync::OnceLock<[(f32, f32); RING]> = std::sync::OnceLock::new();
    ALL.get_or_init(|| std::array::from_fn(|k| (k as f32 / RING as f32 * std::f32::consts::TAU).sin_cos()).map(|(s, c)| (c, s)))
}

impl Blob {
    /// Its shape when nothing presses on it: people round, agents squarish.
    fn rest(&self, k: usize) -> f32 {
        if !self.agent {
            return self.size;
        }
        let (c, s) = angles()[k];
        0.98 * self.size * (c.abs().powf(3.4) + s.abs().powf(3.4)).powf(-1.0 / 3.4)
    }

    /// From its middle to its edge, `angle` from the right, clockwise.
    pub fn edge(&self, angle: f32) -> f32 {
        let at = angle.rem_euclid(std::f32::consts::TAU) / std::f32::consts::TAU * RING as f32;
        let i = at as usize;
        let (a, b) = (self.ring[i % RING], self.ring[(i + 1) % RING]);
        a + (b - a) * (at - i as f32)
    }

    /// Nothing beyond `dist` in the direction `n`.
    fn press(&mut self, n: (f32, f32), dist: f32) {
        for (limit, (c, s)) in self.limit.iter_mut().zip(angles()) {
            let along = c * n.0 + s * n.1;
            if along > 0.05 {
                *limit = limit.min(dist / along);
            }
        }
    }
}

impl Tank {
    /// Who is there, in the order of their places, in `w` by `h`.
    pub fn set(&mut self, who: &[Who], w: f32, h: f32, now: f64) {
        let same = self.w == w && self.h == h && self.blobs.len() == who.len()
            && self.blobs.iter().zip(who).all(|(b, p)| b.id == p.id && self.areas[b.area].group == p.group);
        if same {
            return;
        }
        // Another window size: everyone stays where they are in it.
        let (kx, ky) = if self.w > 0.0 && self.h > 0.0 { (w / self.w, h / self.h) } else { (1.0, 1.0) };
        self.blobs.iter_mut().for_each(|b| (b.x, b.y) = (b.x * kx, b.y * ky));
        self.hold = (self.hold.0 * kx, self.hold.1 * ky);
        (self.w, self.h) = (w, h);
        let (areas, size) = Self::room(who, w, h);
        (self.areas, self.dirty) = (areas, true);
        let size = size.clamp(2.0, 7.4);
        let mut old = std::mem::take(&mut self.blobs);
        let mut met = vec![0; self.areas.len()];
        for p in who {
            let same = |a: &Area| a.group == p.group && a.here == (p.here && p.group.is_none());
            let Some(at) = self.areas.iter().position(same) else { continue };
            {
                let a = &self.areas[at];
                let (cols, _) = a.grid();
                let rows = a.n.div_ceil(cols);
                let (col, row) = (met[at] % cols, met[at] / cols);
                met[at] += 1;
                // The last row may be shorter: spread it.
                let across = if row + 1 == rows { a.n - row * cols } else { cols };
                let rim = if a.group.is_some() { RIM } else { 0.0 };
                let (cw, ch) = ((a.w - 2.0 * rim) / across as f32, (a.h - 2.0 * rim) / rows as f32);
                // Not in line like soldiers, if there is room.
                let shift = (ch / 2.0 - size * 1.15 - APART / 2.0 - 0.5).clamp(0.0, ch * 0.2) * if col % 2 == 0 { -1.0 } else { 1.0 };
                let home = (a.x + rim + cw * (col as f32 + 0.5), a.y + rim + ch * (row as f32 + 0.5) + shift);
                let size = if p.agent { size } else { size * 0.94 };
                let was = old.iter().position(|b| b.id == p.id).map(|i| old.swap_remove(i));
                let mut blob = was.unwrap_or(Blob {
                    id: p.id.clone(),
                    agent: p.agent,
                    x: home.0,
                    y: home.1,
                    size,
                    ring: [0.0; RING],
                    look: (0.0, 0.0),
                    hit: -9.0,
                    v: (0.0, 0.0),
                    swell: [0.0; RING],
                    limit: [f32::INFINITY; RING],
                    home,
                    area: at,
                    full: size,
                    stuck: 0.0,
                });
                (blob.home, blob.area, blob.size, blob.full, blob.stuck) = (home, at, size, size, 0.0);
                if blob.ring[0] == 0.0 {
                    blob.ring = std::array::from_fn(|k| blob.rest(k));
                }
                self.blobs.push(blob);
            }
        }
        let there = |id: &String| who.iter().any(|p| p.id == *id);
        self.chosen.retain(there);
        self.grab.take_if(|g| !there(&g.0));
        self.wake(now, 0.0);
    }

    /// How `who` fit in `w` by `h`: where the areas are, and how big each can
    /// be.
    pub fn room(who: &[Who], w: f32, h: f32) -> (Vec<Area>, f32) {
        let mut areas: Vec<Area> = Vec::new();
        for p in who {
            let here = p.here && p.group.is_none();
            match areas.iter_mut().find(|a| a.group == p.group && a.here == here) {
                Some(a) => a.n += 1,
                None => areas.push(Area { group: p.group.clone(), here, n: 1, ..Default::default() }),
            }
        }
        // This computer on the left, elsewhere on the right, groups between.
        areas.sort_by_key(|a| (if a.here { 0 } else { 1 + a.group.is_none() as u8 }, a.group.clone()));
        Area { w, h, ..Default::default() }.divide(&mut areas);
        let room = areas.iter().map(|a| a.grid().1).fold(f32::INFINITY, f32::min);
        // So that any two can also pass each other.
        let size = ((room - APART - 1.0) / 2.3).min((h - APART - 2.2) / 4.1);
        (areas, size)
    }

    /// Something was said. `place`: where the user wants it to happen.
    pub fn said(&mut self, from: &str, to: &str, now: f64, place: Option<(f32, f32)>) {
        let (Some(a), Some(b)) = (self.find(from), self.find(to)) else { return };
        if a == b {
            return;
        }
        let again = self.talks.iter().any(|t| t.from == from && t.to == to && now - t.at < 0.25);
        self.talks.retain(|t| !(t.from == from && t.to == to || t.from == to && t.to == from) && now - t.at < TALK);
        self.talks.push(Talk { from: from.into(), to: to.into(), at: now, place });
        self.wake(now, TALK);
        if again {
            return;
        }
        let (dx, dy) = (self.blobs[b].x - self.blobs[a].x, self.blobs[b].y - self.blobs[a].y);
        let d = dx.hypot(dy).max(0.001);
        self.blobs[a].v.0 += dx / d * 62.0;
        self.blobs[a].v.1 += dy / d * 62.0;
        self.blobs[b].hit = now;
    }

    pub fn find(&self, id: &str) -> Option<usize> {
        self.blobs.iter().position(|b| b.id == id)
    }

    /// Whom `id` talks to, the last one first.
    pub fn with(&self, id: &str, now: f64) -> Vec<&str> {
        let live = self.talks.iter().rev().filter(|t| now - t.at < TALK);
        live.filter_map(|t| if t.from == id { Some(t.to.as_str()) } else if t.to == id { Some(t.from.as_str()) } else { None }).collect()
    }

    // ---- by hand

    pub fn toggle(&mut self, id: &str, now: f64) {
        match self.chosen.iter().position(|c| c == id) {
            Some(i) => drop(self.chosen.remove(i)),
            None => self.chosen.extend(self.find(id).map(|i| self.blobs[i].id.clone())),
        }
        let chosen = std::mem::take(&mut self.chosen);
        self.choose(chosen, now);
    }

    pub fn choose(&mut self, ids: Vec<String>, now: f64) {
        self.chosen = ids;
        let n = self.chosen.len().max(1) as f32;
        let at = self.blobs.iter().filter(|b| self.chosen.contains(&b.id)).fold((0.0, 0.0), |s, b| (s.0 + b.x / n, s.1 + b.y / n));
        self.pull(at, now);
    }

    /// Gather the chosen here.
    pub fn pull(&mut self, at: (f32, f32), now: f64) {
        let edge = 6f32.min(self.w / 2.0).min(self.h / 2.0);
        self.hold = (at.0.clamp(edge, self.w - edge), at.1.clamp(edge, self.h - edge));
        self.wake(now, 0.0);
    }

    pub fn hold(&self) -> (f32, f32) {
        self.hold
    }

    /// Hang the blob `id` on the mouse, or let go.
    pub fn grab(&mut self, on: Option<(String, f32, f32)>, now: f64) {
        self.grab = on;
        self.wake(now, 0.0);
    }

    /// Who is at this place.
    pub fn under(&self, x: f32, y: f32) -> Option<&Blob> {
        self.blobs.iter().find(|b| (x - b.x).hypot(y - b.y) <= b.edge((y - b.y).atan2(x - b.x)).max(1.5))
    }

    /// Those whose middle is inside the loop.
    pub fn within(&self, points: &[(f32, f32)]) -> Vec<String> {
        let inside = |x: f32, y: f32| {
            let ends = points.iter().zip(points.iter().cycle().skip(1));
            ends.filter(|(a, b)| (a.1 > y) != (b.1 > y) && x < (b.0 - a.0) * (y - a.1) / (b.1 - a.1) + a.0).count() % 2 == 1
        };
        self.blobs.iter().filter(|b| inside(b.x, b.y)).map(|b| b.id.clone()).collect()
    }

    // ---- motion

    fn wake(&mut self, now: f64, lasts: f64) {
        self.until = self.until.max(now + lasts + CALM);
        self.quiet = 0;
        self.dirty = true;
    }

    /// Whether the next picture will differ from this one.
    pub fn moving(&self) -> bool {
        !self.still && !self.blobs.is_empty() && (self.time < self.until || self.grab.is_some())
    }

    /// Without motion: when somebody stops talking, and things change.
    pub fn changes(&self, now: f64) -> Option<f64> {
        let ends = self.talks.iter().map(|t| t.at + TALK - now).filter(|left| *left > 0.0);
        ends.min_by(f64::total_cmp).filter(|_| self.still)
    }

    pub fn advance(&mut self, now: f64) {
        let before = self.talks.len();
        self.talks.retain(|t| now - t.at < TALK);
        if self.still && (before != self.talks.len() || std::mem::take(&mut self.dirty)) {
            self.dirty = false;
            self.place(now);
        }
        if !self.moving() {
            self.time = now;
            return;
        }
        // Behind by more than this, nobody would see how it got there.
        self.time = self.time.max(now - 0.25);
        self.trade();
        let (bonds, target) = self.targets();
        if self.time + STEP > now {
            return;
        }
        while self.time + STEP <= now {
            self.time += STEP;
            self.step(&bonds, &target);
        }
        let slow = |b: &Blob| b.v.0.hypot(b.v.1) < 0.06 && b.stuck == 0.0 && b.full - b.size < 0.05 && b.swell.iter().all(|v| v.abs() < 0.06);
        let calm = self.talks.is_empty() && self.grab.is_none() && self.blobs.iter().all(slow);
        self.quiet = if calm { self.quiet + 1 } else { 0 };
        if self.quiet > 8 {
            self.until = self.time;
        }
    }

    /// Two on their way home to the same area take each other's place if that
    /// is shorter: then they needn't pass.
    fn trade(&mut self) {
        let group = self.targets().0.group;
        for i in 0..self.blobs.len() {
            for j in i + 1..self.blobs.len() {
                let (a, b) = (&self.blobs[i], &self.blobs[j]);
                if group[i].is_some() || group[j].is_some() || a.area != b.area {
                    continue;
                }
                let way = |b: &Blob, home: (f32, f32)| (b.x - home.0).powi(2) + (b.y - home.1).powi(2);
                if way(a, b.home) + way(b, a.home) + 4.0 < way(a, a.home) + way(b, b.home) {
                    (self.blobs[i].home, self.blobs[j].home) = (b.home, a.home);
                }
            }
        }
    }

    /// Who talks to whom, and where each is drawn.
    fn targets(&self) -> (Bonds, Vec<(f32, f32)>) {
        let mut pairs = Vec::new();
        let mut group: Vec<Option<usize>> = vec![None; self.blobs.len()];
        let mut place: Vec<Option<(f32, f32)>> = vec![None; self.blobs.len()];
        for t in &self.talks {
            let (Some(a), Some(b)) = (self.find(&t.from), self.find(&t.to)) else { continue };
            pairs.push((a.min(b), a.max(b)));
            let (ga, gb) = (group[a].unwrap_or(a), group[b].unwrap_or(b));
            let to = ga.min(gb);
            let spot = t.place.or(place[ga]).or(place[gb]);
            (group[a], group[b]) = (Some(ga), Some(gb));
            group.iter_mut().flatten().filter(|g| **g == ga || **g == gb).for_each(|g| *g = to);
            place[to] = spot;
        }
        // Halfway between where they live, and clear of the other groups.
        let mut spots: Vec<(usize, f32, f32, f32)> = Vec::new();
        for g in 0..self.blobs.len() {
            let all: Vec<&Blob> = self.blobs.iter().zip(&group).filter(|(_, o)| **o == Some(g)).map(|(b, _)| b).collect();
            if all.is_empty() {
                continue;
            }
            let n = all.len() as f32;
            let mean = (all.iter().map(|b| b.home.0).sum::<f32>() / n, all.iter().map(|b| b.home.1).sum::<f32>() / n);
            let at = place[g].unwrap_or(mean);
            spots.push((g, at.0, at.1, all.iter().map(|b| b.size * b.size).sum::<f32>().sqrt() * 1.25));
        }
        for _ in 0..12 {
            for i in 0..spots.len() {
                for j in i + 1..spots.len() {
                    let (dx, dy) = (spots[j].1 - spots[i].1, spots[j].2 - spots[i].2);
                    let d = dx.hypot(dy);
                    let over = spots[i].3 + spots[j].3 + APART - d;
                    if over > 0.0 {
                        let (nx, ny) = if d < 0.01 { (1.0, 0.0) } else { (dx / d, dy / d) };
                        (spots[i].1, spots[i].2) = (spots[i].1 - nx * over / 2.0, spots[i].2 - ny * over / 2.0);
                        (spots[j].1, spots[j].2) = (spots[j].1 + nx * over / 2.0, spots[j].2 + ny * over / 2.0);
                    }
                }
            }
            for s in &mut spots {
                let keep = |v: f32, all: f32| if all < 2.0 * s.3 { all / 2.0 } else { v.clamp(s.3, all - s.3) };
                (s.1, s.2) = (keep(s.1, self.w), keep(s.2, self.h));
            }
        }
        let target = self.blobs.iter().zip(&group).map(|(b, g)| match g {
            _ if self.grab.as_ref().is_some_and(|g| g.0 == b.id) => self.grab.as_ref().map_or(b.home, |g| (g.1, g.2)),
            Some(g) => spots.iter().find(|s| s.0 == *g).map_or(b.home, |s| (s.1, s.2)),
            None if self.chosen.contains(&b.id) => self.hold,
            None => b.home,
        });
        let target = target.collect();
        (Bonds { group, pairs }, target)
    }

    fn step(&mut self, bonds: &Bonds, target: &[(f32, f32)]) {
        let dt = STEP as f32;
        let t = self.time as f32 % 10_000.0;
        for (i, b) in self.blobs.iter_mut().enumerate() {
            let held = self.grab.as_ref().is_some_and(|g| g.0 == b.id);
            let (k, drag, drift) = match bonds.group[i] {
                _ if held => (26.0, 7.0, 0.0),
                Some(_) => (5.0, 1.5, 5.0),
                None if self.chosen.contains(&b.id) => (5.0, 3.4, 0.0),
                None => (4.0, 3.6, 0.0),
            };
            let own = i as f32;
            b.v.0 += ((target[i].0 - b.x) * k + drift * (t * 0.7 + own * 2.1).sin()) * dt;
            b.v.1 += ((target[i].1 - b.y) * k + drift * (t * 0.6 + own * 1.3).cos()) * dt;
            let f = (-drag * dt).exp();
            b.v = (b.v.0 * f, b.v.1 * f);
            // Someone in the way: get small and slip through.
            let far = (target[i].0 - b.x).hypot(target[i].1 - b.y);
            let free = bonds.group[i].is_none() && !held && !self.chosen.contains(&b.id);
            b.stuck = match b.stuck {
                _ if !free || far < 1.5 => 0.0,
                s if s < 0.0 => (s + dt).min(0.0),
                s if s > 0.3 => -1.5,
                s if b.v.0.hypot(b.v.1) < 4.0 => s + dt,
                _ => 0.0,
            };
            b.size += (b.full * if b.stuck < 0.0 { 0.45 } else { 1.0 } - b.size) * 5.0 * dt;
        }
        for i in 0..self.blobs.len() {
            for j in i + 1..self.blobs.len() {
                let (left, right) = self.blobs.split_at_mut(j);
                let (a, b) = (&mut left[i], &mut right[0]);
                let (dx, dy) = (b.x - a.x, b.y - a.y);
                let d = dx.hypot(dy).max(0.001);
                let n = (dx / d, dy / d);
                // Whoever has nothing to do with it makes way.
                let (force, wa, wb) = if bonds.talk(i, j) {
                    let over = a.size + b.size + TOUCH - d;
                    let closing = (b.v.0 - a.v.0) * n.0 + (b.v.1 - a.v.1) * n.1;
                    let (ma, mb) = (a.size * a.size, b.size * b.size);
                    (if over > 0.0 { 150.0 * over - 2.2 * closing } else { 12.0 * over.max(-6.0) }, mb / (ma + mb), ma / (ma + mb))
                } else {
                    let over = a.size + b.size + APART + 1.0 - d;
                    let yields = |mine: Option<usize>, other: Option<usize>| if mine.is_some() && other.is_none() { 0.25 } else { 1.0 };
                    (if over > 0.0 { 60.0 * over + 20.0 * over * over } else { 0.0 }, yields(bonds.group[i], bonds.group[j]), yields(bonds.group[j], bonds.group[i]))
                };
                a.v = (a.v.0 - force * n.0 * wa * dt, a.v.1 - force * n.1 * wa * dt);
                b.v = (b.v.0 + force * n.0 * wb * dt, b.v.1 + force * n.1 * wb * dt);
            }
        }
        for b in &mut self.blobs {
            let (top, speed) = (90.0, b.v.0.hypot(b.v.1));
            if speed > top {
                b.v = (b.v.0 * top / speed, b.v.1 * top / speed);
            }
            (b.x, b.y) = (b.x + b.v.0 * dt, b.y + b.v.1 * dt);
        }
        self.part(bonds, 0.62, 2);
        self.press(bonds);
        for b in &mut self.blobs {
            let rest: [f32; RING] = std::array::from_fn(|k| b.rest(k));
            let lost = rest.iter().zip(&b.ring).map(|(s, r)| s * s - r * r).sum::<f32>();
            let push = 90.0 * lost / RING as f32 / b.size;
            let was = b.ring;
            for k in 0..RING {
                let bend = was[(k + 1) % RING] + was[(k + RING - 1) % RING] - 2.0 * was[k];
                b.swell[k] += (-70.0 * (was[k] - rest[k]) + 260.0 * bend + push - 3.4 * b.swell[k]) * dt;
                b.ring[k] = (was[k] + b.swell[k] * dt).max(0.3 * b.size);
                if b.ring[k] > b.limit[k] {
                    b.swell[k] = b.swell[k].min(0.0) - (b.ring[k] - b.limit[k]) * 6.0;
                    b.ring[k] = b.limit[k];
                }
            }
        }
        self.glance(bonds, dt * 7.0);
    }

    /// Move apart whoever is closer than `share` of their sizes allows.
    fn part(&mut self, bonds: &Bonds, share: f32, times: usize) {
        for _ in 0..times {
            for i in 0..self.blobs.len() {
                for j in i + 1..self.blobs.len() {
                    let (left, right) = self.blobs.split_at_mut(j);
                    let (a, b) = (&mut left[i], &mut right[0]);
                    let gap = bonds.gap(i, j);
                    let (dx, dy) = (b.x - a.x, b.y - a.y);
                    let d = dx.hypot(dy);
                    let over = share * (a.size + b.size) + gap - d;
                    if over > 0.0 {
                        let (nx, ny) = if d < 0.01 { (1.0, 0.0) } else { (dx / d, dy / d) };
                        (a.x, a.y) = (a.x - nx * over / 2.0, a.y - ny * over / 2.0);
                        (b.x, b.y) = (b.x + nx * over / 2.0, b.y + ny * over / 2.0);
                    }
                }
            }
            for b in &mut self.blobs {
                let edge = share.max(0.62) * b.size + 0.6;
                (b.x, b.y) = (b.x.clamp(edge, (self.w - edge).max(edge)), b.y.clamp(edge, (self.h - edge).max(edge)));
            }
        }
    }

    /// Work out what the others and the walls leave of each.
    fn press(&mut self, bonds: &Bonds) {
        for b in &mut self.blobs {
            b.limit = [f32::INFINITY; RING];
            for (n, d) in [((-1.0, 0.0), b.x), ((1.0, 0.0), self.w - b.x), ((0.0, -1.0), b.y), ((0.0, 1.0), self.h - b.y)] {
                b.press(n, d - 0.6);
            }
        }
        for i in 0..self.blobs.len() {
            for j in i + 1..self.blobs.len() {
                let (left, right) = self.blobs.split_at_mut(j);
                let (a, b) = (&mut left[i], &mut right[0]);
                let gap = bonds.gap(i, j);
                let (dx, dy) = (b.x - a.x, b.y - a.y);
                let d = dx.hypot(dy).max(0.001);
                // One that is squeezed can be much longer than wide.
                if d < 2.0 * (a.size + b.size) + gap {
                    let share = d * a.size / (a.size + b.size);
                    a.press((dx / d, dy / d), share - gap / 2.0);
                    b.press((-dx / d, -dy / d), d - share - gap / 2.0);
                }
            }
        }
    }

    /// Turn the eyes to whoever they talk to, `k` of the way.
    fn glance(&mut self, bonds: &Bonds, k: f32) {
        for i in 0..self.blobs.len() {
            let b = &self.blobs[i];
            let other = bonds.group[i].and_then(|_| {
                let last = self.talks.iter().rev().find(|t| t.from == b.id || t.to == b.id)?;
                self.find(if last.from == b.id { &last.to } else { &last.from })
            });
            let to = other.map_or((0.0, 0.0), |o| {
                let (dx, dy) = (self.blobs[o].x - b.x, self.blobs[o].y - b.y);
                let d = dx.hypot(dy).max(0.001);
                (dx / d, dy / d)
            });
            let look = &mut self.blobs[i].look;
            *look = (look.0 + (to.0 - look.0) * k, look.1 + (to.1 - look.1) * k);
        }
    }

    /// Everyone where they would end up, at once.
    fn place(&mut self, now: f64) {
        self.time = now;
        let (bonds, target) = self.targets();
        for (b, at) in self.blobs.iter_mut().zip(&target) {
            (b.size, b.stuck) = (b.full, 0.0);
            (b.x, b.y, b.v) = (at.0, at.1, (0.0, 0.0));
        }
        // Two in one place part in some direction: not all in the same.
        for (i, b) in self.blobs.iter_mut().enumerate() {
            let (s, c) = (i as f32 * 2.4).sin_cos();
            (b.x, b.y) = (b.x + c * 0.1, b.y + s * 0.1);
        }
        for _ in 0..150 {
            for (b, at) in self.blobs.iter_mut().zip(&target) {
                (b.x, b.y) = (b.x + (at.0 - b.x) * 0.04, b.y + (at.1 - b.y) * 0.04);
            }
            for &(i, j) in &bonds.pairs {
                let (dx, dy) = (self.blobs[j].x - self.blobs[i].x, self.blobs[j].y - self.blobs[i].y);
                (self.blobs[i].x, self.blobs[i].y) = (self.blobs[i].x + dx * 0.1, self.blobs[i].y + dy * 0.1);
                (self.blobs[j].x, self.blobs[j].y) = (self.blobs[j].x - dx * 0.1, self.blobs[j].y - dy * 0.1);
            }
            self.part(&bonds, 1.0, 1);
        }
        self.part(&bonds, 1.0, 30);
        self.press(&bonds);
        for b in &mut self.blobs {
            b.swell = [0.0; RING];
            b.ring = std::array::from_fn(|k| b.rest(k).min(b.limit[k]).max(0.3 * b.size));
        }
        self.glance(&bonds, 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(n: usize) -> Vec<Who> {
        // As many as anybody would be shown.
        (0..n).map(|i| Who { id: format!("p{i:02}"), agent: i % 3 != 0, here: i < n.div_ceil(2), group: None }).collect()
    }

    /// The same, some of them in two groups across both sides.
    fn grouped(n: usize) -> Vec<Who> {
        let mut who = names(n);
        for (i, p) in who.iter_mut().enumerate().skip(1) {
            p.group = [None, Some("api".to_string()), Some("books".to_string())][i % 3].clone();
        }
        who
    }

    struct Dice(u32);

    impl Dice {
        fn up_to(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (self.0 >> 8) as usize % n
        }
    }

    /// The smallest gap between the edges of `a` and `b`.
    fn gap(a: &Blob, b: &Blob) -> f32 {
        let one = |a: &Blob, b: &Blob| {
            let points = angles().iter().zip(&a.ring).map(|((c, s), r)| (a.x + c * r, a.y + s * r));
            points.map(|(x, y)| (x - b.x).hypot(y - b.y) - b.edge((y - b.y).atan2(x - b.x))).fold(f32::INFINITY, f32::min)
        };
        one(a, b).min(one(b, a))
    }

    /// Everything that has to hold at any moment.
    fn check(t: &Tank, now: f64, what: &str) {
        let (bonds, _) = t.targets();
        for (i, a) in t.blobs.iter().enumerate() {
            for ((c, s), r) in angles().iter().zip(&a.ring) {
                let (x, y) = (a.x + c * r, a.y + s * r);
                assert!((0.0..=t.w).contains(&x) && (0.0..=t.h).contains(&y), "{what} at {now:.2}: {} is out at {x:.1},{y:.1}", a.id);
            }
            for (j, b) in t.blobs.iter().enumerate().skip(i + 1) {
                let talk = bonds.talk(i, j);
                let (g, least) = (gap(a, b), if talk { 0.3 } else { 1.4 });
                assert!(g > least, "{what} at {now:.2}: {} and {} are {g:.2} apart, talk: {talk}", a.id, b.id);
            }
        }
    }

    const SIZES: [(f32, f32); 3] = [(118.0, 46.0), (78.0, 26.0), (200.0, 90.0)];

    #[test]
    fn only_those_who_talk_touch_and_all_come_to_rest() {
        for (w, h) in SIZES {
            for who in [names(2), names(3), names(7), names(12), names(20), grouped(7), grouped(12)] {
                let n = who.len();
                let mut t = Tank::default();
                t.set(&who, w, h, 0.0);
                let (mut dice, mut now, mut last) = (Dice(n as u32), 0.0, 0.0);
                while now < 30.0 {
                    if dice.up_to(25) == 0 {
                        let (a, b) = (dice.up_to(n), dice.up_to(n));
                        t.said(&who[a].id, &who[b].id, now, None);
                        last = now;
                    }
                    now += 0.033;
                    t.advance(now);
                    check(&t, now, &format!("{n} in {w}x{h}"));
                }
                while t.moving() {
                    now += 0.033;
                    t.advance(now);
                    check(&t, now, "calming down");
                    assert!(now < last + TALK + CALM + 0.1, "{n} in {w}x{h} never rest");
                }
                let at: Vec<_> = t.blobs.iter().map(|b| (b.x, b.y)).collect();
                t.advance(now + 100.0);
                assert_eq!(at, t.blobs.iter().map(|b| (b.x, b.y)).collect::<Vec<_>>());
                if t.areas.len() > 2 {
                    for b in &t.blobs {
                        let a = &t.areas[b.area];
                        let r = b.ring.iter().fold(0.0f32, |a, r| a.max(*r));
                        let inside = b.x - r > a.x && b.x + r < a.x + a.w && b.y - r > a.y && b.y + r < a.y + a.h;
                        assert!(inside || n > 10, "{} is not in its group in {w}x{h}: {},{} {r} {a:?}", b.id, b.x, b.y);
                    }
                }
                if n <= 10 {
                    let away = |b: &Blob| (b.x - b.home.0).hypot(b.y - b.home.1);
                    assert!(t.blobs.iter().all(|b| away(b) < 1.5), "{n} in {w}x{h} are not home: {:?}", t.blobs.iter().map(|b| (b.size, b.home, b.x, b.y, b.v)).collect::<Vec<_>>());
                }
            }
        }
    }

    #[test]
    fn who_talks_meets_and_parts_again() {
        for still in [false, true] {
            let mut t = Tank { still, ..Default::default() };
            t.set(&names(7), 118.0, 46.0, 0.0);
            t.said("p01", "p05", 1.0, None);
            t.said("p05", "p02", 1.1, None);
            let (mut now, mut met) = (1.1, 0);
            while now < 7.0 {
                now += 0.033;
                t.advance(now);
                check(&t, now, "three talk");
                let near = |a: &str, b: &str| gap(&t.blobs[t.find(a).unwrap()], &t.blobs[t.find(b).unwrap()]) < 2.0;
                // The third two only have a friend in common.
                met += (now > 3.5 && near("p01", "p05") && near("p05", "p02") && !near("p01", "p02")) as u32;
            }
            assert!(met > 60, "still {still}: together only {met} times");
            assert_eq!(t.with("p05", now), ["p02", "p01"]);
            assert_eq!(t.changes(now).is_some(), still);
            while now < 20.0 {
                now += 0.1;
                t.advance(now);
            }
            assert!(t.with("p05", now).is_empty());
            check(&t, now, "apart");
            assert!(t.blobs.iter().all(|b| (b.x - b.home.0).hypot(b.y - b.home.1) < 1.0), "still {still}: not home");
            assert!(!t.moving() && t.changes(now).is_none());
        }
    }

    #[test]
    fn without_motion_the_rules_hold_too() {
        for (w, h) in SIZES {
            for n in [2, 7, 20] {
                let mut t = Tank { still: true, ..Default::default() };
                let who = names(n);
                t.set(&who, w, h, 0.0);
                let (mut dice, mut now) = (Dice(5), 0.0);
                for _ in 0..200 {
                    now += dice.up_to(40) as f64 / 10.0;
                    t.advance(now);
                    t.said(&who[dice.up_to(n)].id, &who[dice.up_to(n)].id, now, None);
                    t.advance(now);
                    check(&t, now, &format!("still, {n} in {w}x{h}"));
                    assert!(!t.moving());
                }
            }
        }
    }

    #[test]
    fn choosing_gathers_but_does_not_touch() {
        for still in [false, true] {
            let mut t = Tank { still, ..Default::default() };
            t.set(&names(7), 118.0, 46.0, 0.0);
            let all = t.within(&[(0.0, 0.0), (118.0, 0.0), (118.0, 46.0), (0.0, 46.0)]);
            assert_eq!(all.len(), 7);
            assert!(t.within(&[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)]).is_empty() && t.within(&[]).is_empty());
            t.toggle("p01", 0.0);
            t.toggle("p05", 0.0);
            t.toggle("p06", 0.0);
            t.toggle("p06", 0.0);
            t.toggle("nobody", 0.0);
            assert_eq!(t.chosen, ["p01", "p05"]);
            t.pull((40.0, 20.0), 0.0);
            let mut now = 0.0;
            while now < 5.0 {
                now += 0.033;
                t.advance(now);
                check(&t, now, "gathering");
            }
            for id in ["p01", "p05"] {
                let b = &t.blobs[t.find(id).unwrap()];
                assert!((b.x - 40.0).hypot(b.y - 20.0) < 16.0, "still {still}: {id} is at {},{}", b.x, b.y);
                assert_eq!(t.under(b.x, b.y).unwrap().id, id);
            }
            // Told: now they do, and where they were pulled.
            let place = Some(t.hold());
            t.choose(Vec::new(), now);
            t.said("p00", "p01", now, place);
            t.said("p00", "p05", now, place);
            for _ in 0..120 {
                now += 0.033;
                t.advance(now);
                check(&t, now, "told");
            }
            let me = &t.blobs[t.find("p00").unwrap()];
            assert!((me.x - 40.0).hypot(me.y - 20.0) < 16.0, "still {still}: {},{}", me.x, me.y);
        }
    }

    /// Keys can come faster than time passes.
    #[test]
    fn what_was_begun_goes_on_whatever_else_happens() {
        let mut t = Tank::default();
        t.set(&names(4), 100.0, 40.0, 0.0);
        let mut now = 0.0;
        while t.moving() {
            now += 0.033;
            t.advance(now);
        }
        t.toggle("p01", now);
        t.toggle("p03", now);
        (0..50).for_each(|_| t.advance(now));
        while t.moving() {
            now += 0.033;
            t.advance(now);
        }
        let (a, b) = (&t.blobs[1], &t.blobs[3]);
        assert!((a.x - b.x).hypot(a.y - b.y) < a.size + b.size + 8.0, "they did not gather");
        // In a window of another size they are where they were.
        let (x, y) = (a.x / 100.0, a.y / 40.0);
        t.set(&names(4), 200.0, 60.0, now);
        let a = &t.blobs[1];
        assert!((a.x / 200.0 - x).abs() < 0.01 && (a.y / 60.0 - y).abs() < 0.01);
    }

    #[test]
    fn people_come_and_go() {
        let mut t = Tank::default();
        t.set(&names(5), 100.0, 40.0, 0.0);
        t.toggle("p04", 0.0);
        t.grab(Some(("p03".into(), 5.0, 5.0)), 0.0);
        assert!(t.moving());
        t.said("p03", "p04", 0.0, None);
        t.advance(0.1);
        t.set(&names(3), 100.0, 40.0, 0.1);
        assert!(t.chosen.is_empty() && t.grab.is_none());
        let mut now = 0.1;
        while now < 1.0 {
            now += 0.03;
            t.advance(now);
        }
        // An hour later, as after closing the lid.
        t.set(&names(20), 60.0, 20.0, now);
        t.advance(now + 3600.0);
        assert!(t.blobs.iter().all(|b| b.x.is_finite() && b.y.is_finite()));
        t.set(&[], 0.0, 0.0, now);
        t.advance(now + 3601.0);
        t.pull((3.0, 3.0), now);
        assert!(!t.moving() && t.under(0.0, 0.0).is_none());
    }
}
