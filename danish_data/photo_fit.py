"""Fits an oblique photo to the ground: the published camera of a Skråfoto is off by up to
half a degree on some flights, which at three kilometres is up to twenty metres, another way
in each photo. In
Dalum, Odense, the outlines of the houses lay in the neighbours' gardens, and the walls read
as grass.

GeoDanmark's building outlines carry the height of every corner, the edge of the roof as it
was traced in 3D. Laid over the photo through its camera, the edges of some hundred roofs
match the photo's own edges at one shift and at no other. Found in each part of the photo,
those shifts are what one small turn of the camera makes, 0.3 degrees in Dalum; `fit` finds it."""
import math

import numpy as np

# How far the camera may be off, in metres on the ground, and the first look's step in pixels.
REACH_M = 24.0
STEP = 3
# Roof edge points used at most, one per half metre of edge.
MAX_POINTS = 5000
MIN_POINTS = 300
# The best shift has to stand out: this many times the spread of the other shifts' scores.
MIN_PEAK = 6.0
# The first look, at a square of this many pixels, settles it when a shift stands out so clearly.
LOOK_PX = 600
SURE_PEAK = 10.0
# Parts along each side of the photo, how clear a part's own shift has to be, and how far it may
# lie from where the camera's turn puts it.
PARTS = 5
PART_PEAK = 4.5
PART_SLACK_M = 1.2


def edge_field(grey):
    """The photo's edges as complex numbers: how clear an edge is, 0 to 1, and which way it
    runs, at twice its angle so that light to dark counts as dark to light."""
    grey = grey.astype(np.float32)
    gx = np.zeros_like(grey)
    gy = np.zeros_like(grey)
    gx[1:-1, 1:-1] = (2 * (grey[1:-1, 2:] - grey[1:-1, :-2]) + grey[:-2, 2:] - grey[:-2, :-2]
                      + grey[2:, 2:] - grey[2:, :-2])
    gy[1:-1, 1:-1] = (2 * (grey[2:, 1:-1] - grey[:-2, 1:-1]) + grey[2:, :-2] - grey[:-2, :-2]
                      + grey[2:, 2:] - grey[:-2, 2:])
    size = np.hypot(gx, gy)
    strong = max(float(np.percentile(size[::4, ::4], 90)), 1.0)
    turned = (gx + 1j * gy) ** 2 / np.maximum(size, 1e-3) ** 2
    return (turned * np.minimum(size / strong, 1.0)).astype(np.complex64)


def edge_points(corners, project, detail, shape):
    """Points along roof edges in the reduced photo's pixels, with the way across the edge as
    `edge_field` has it. `corners` is a list of (n, 3) arrays, closed outlines with heights."""
    starts = np.concatenate([c[:-1] for c in corners])
    ends = np.concatenate([c[1:] for c in corners])
    long = np.hypot(*(ends - starts)[:, :2].T) >= 2.0
    starts, ends = starts[long], ends[long]
    if not len(starts):
        return np.zeros((0, 2)), np.zeros(0, dtype=np.complex64)
    c0, r0 = project(*starts.T)
    c1, r1 = project(*ends.T)
    a = np.stack([c0, r0], axis=1) / detail - 0.5
    b = np.stack([c1, r1], axis=1) / detail - 0.5
    length = np.hypot(*(b - a).T)
    keep = (length >= 3) & (length < 1000)
    a, b, length = a[keep], b[keep], length[keep]
    counts = np.maximum((length / 1.5).astype(int), 1)
    of = np.repeat(np.arange(len(a)), counts)
    along = (np.concatenate([np.arange(n) for n in counts]) + 0.5) / counts[of] if len(of) else np.zeros(0)
    points = a[of] + (b - a)[of] * along[:, None]
    across = 1j * ((b - a)[:, 0] + 1j * (b - a)[:, 1]) / length
    inside = ((points[:, 0] >= 0) & (points[:, 1] >= 0) & (points[:, 0] < shape[1]) & (points[:, 1] < shape[0]))
    return points[inside], (across ** 2)[of][inside].astype(np.complex64)


def scores(field, points, across, shifts):
    """How well the edges lie on the photo's at each of `shifts` (n, 2)."""
    height, width = field.shape
    against = np.conj(across)
    out = np.empty(len(shifts), dtype=np.float32)
    base_c, base_r = points[:, 0].round().astype(np.int64), points[:, 1].round().astype(np.int64)
    for k, (dc, dr) in enumerate(shifts):
        c, r = np.clip(base_c + int(dc), 0, width - 1), np.clip(base_r + int(dr), 0, height - 1)
        out[k] = float((field[r, c] * against).real.mean())
    return out


def grid(centre, reach, step):
    line = np.arange(-reach, reach + 1, step)
    dc, dr = np.meshgrid(line + centre[0], line + centre[1])
    return np.stack([dc.ravel(), dr.ravel()], axis=1)


def best_shift(field, points, across, reach, centre=(0, 0)):
    """(shift, how far it stands out) of the edges against the photo."""
    coarse = grid(centre, reach, STEP)
    found = scores(field, points, across, coarse)
    top = coarse[int(found.argmax())]
    middle = float(np.median(found))
    spread = 1.4826 * float(np.median(np.abs(found - middle))) + 1e-6
    fine = grid(top, STEP, 1)
    near = scores(field, points, across, fine)
    return fine[int(near.argmax())].astype(float), (float(near.max()) - middle) / spread


def turned(rotation, turn):
    """The camera's rotation matrix after the small `turn` (three angles, in radians)."""
    x, y, z = turn
    size = math.sqrt(x * x + y * y + z * z)
    if size < 1e-12:
        return rotation
    k = np.array([[0, -z, y], [z, 0, -x], [-y, x, 0]]) / size
    return (np.eye(3) + math.sin(size) * k + (1 - math.cos(size)) * k @ k) @ rotation


def turn_from(photo, at, moved, slack):
    """The turn of the camera that moves the points `at` (photo pixels) by `moved`, by least
    squares over those of them that agree to `slack` pixels; and how many do."""
    scale = photo.f / photo.pix
    a = (at[:, 0] - photo.cols / 2 - photo.ppo[0] / photo.pix) / scale
    b = -(at[:, 1] - photo.rows / 2 + photo.ppo[1] / photo.pix) / scale
    rows = np.empty((2 * len(at), 3))
    rows[0::2] = np.stack([a * b, -(1 + a * a), -b], axis=1) * scale
    rows[1::2] = np.stack([-(1 + b * b), a * b, -a], axis=1) * scale
    keep = np.ones(len(at), dtype=bool)
    while True:
        used = np.repeat(keep, 2)
        turn = np.linalg.lstsq(rows[used], moved.ravel()[used], rcond=None)[0]
        off = np.abs(rows @ turn - moved.ravel()).reshape(-1, 2).max(axis=1)
        if off[keep].max() <= slack or keep.sum() <= 4:
            return turn, int((off <= slack).sum())
        keep[np.flatnonzero(keep)[off[keep].argmax()]] = False


def fit(photo, grey, corners, rng=None):
    """The turn of `photo`'s camera that lays `corners` on it, as (turn, peak), or None when
    the photo shows too few roofs or no turn stands out. `grey` is the photo at 1/photo.detail
    of its size."""
    detail = photo.detail
    reach = int(REACH_M / 0.1 / detail)
    rng = rng or np.random.default_rng(1)
    given = photo.rotation

    def points_at(turn):
        photo.rotation = turned(given, turn)
        try:
            return edge_points(corners, photo.project, detail, grey.shape)
        finally:
            photo.rotation = given

    def some(points, across, most):
        if len(points) <= most:
            return points, across
        pick = rng.choice(len(points), most, replace=False)
        return points[pick], across[pick]
    turn = np.zeros(3)
    points, across = points_at(turn)
    if len(points) < MIN_POINTS:
        return None
    # Most flights are right, and one look tells: the part of the photo with most roofs, laid
    # where the camera says, against a spread of other places.
    cells = np.floor(points / LOOK_PX).astype(int)
    kinds, of, counts = np.unique(cells, axis=0, return_inverse=True, return_counts=True)
    m = of.ravel() == counts.argmax()
    if m.sum() >= MIN_POINTS:
        low = np.maximum(kinds[counts.argmax()] * LOOK_PX - reach, 0)
        high = (kinds[counts.argmax()] + 1) * LOOK_PX + reach
        look = edge_field(grey[low[1]:high[1], low[0]:high[0]])
        here, there = some(points[m] - low, across[m], 3000)
        away = grid((0, 0), reach, reach // 5)
        others = scores(look, here, there, away[np.abs(away).max(axis=1) > 8])
        middle = float(np.median(others))
        spread = 1.4826 * float(np.median(np.abs(others - middle))) + 1e-6
        close = scores(look, here, there, grid((0, 0), 3, 1))
        right = grid((0, 0), 3, 1)[int(close.argmax())]
        peak = (float(close.max()) - middle) / spread
        if np.hypot(*right) <= 1.5 and peak >= SURE_PEAK and close.max() > 1.5 * others.max():
            return turn, peak
    # Only the part of the photo that shows the roofs.
    corner = np.maximum(points.min(axis=0).astype(int) - 2 * reach, 0)
    far = points.max(axis=0).astype(int) + 2 * reach
    field = edge_field(grey[corner[1]:far[1], corner[0]:far[0]])
    shift, peak = best_shift(field, *some(points - corner, across, MAX_POINTS), reach)
    if peak < MIN_PEAK:
        return None
    if np.hypot(*shift) <= 1.5:
        return turn, peak
    turn, _ = turn_from(photo, np.array([[photo.cols / 2, photo.rows / 2]]) if len(points) < 4 * MIN_POINTS
                        else (points[None].mean(axis=1) + 0.5) * detail, shift[None] * detail, math.inf)
    # A camera turned about its own axis moves one end of the photo another way than the
    # other: the shift again in each part of it that has roofs enough, twice, as the parts
    # stand out better once they lie closer.
    for near in (15, 5):
        points, across = points_at(turn)
        parts = np.floor(points / (np.array(grey.shape[::-1]) / PARTS)).astype(int)
        at, moved = [], []
        for part in range(PARTS * PARTS):
            m = np.flatnonzero(parts[:, 0] * PARTS + parts[:, 1] == part)
            if len(m) < MIN_POINTS:
                continue
            more, stands = best_shift(field, *some(points[m] - corner, across[m], 1500), near)
            if stands >= PART_PEAK and np.abs(more).max() < near:
                at.append((points[m].mean(axis=0) + 0.5) * detail)
                moved.append(more * detail)
        if len(at) < 4:
            break
        more, agree = turn_from(photo, np.array(at), np.array(moved), PART_SLACK_M / 0.1)
        if agree < max(4, 0.5 * len(at)):
            break
        turn = turn + more
    points, across = points_at(turn)
    left, peak = best_shift(field, *some(points - corner, across, MAX_POINTS), reach)
    # Still metres off after all that: what was found was no turn of the camera.
    return (turn, peak) if peak >= MIN_PEAK and np.hypot(*left) * detail * 0.1 <= 1.5 else None
