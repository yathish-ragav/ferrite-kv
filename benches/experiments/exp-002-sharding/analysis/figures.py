"""Deterministic SVG panels for the frozen primary design."""

from decimal import Context, Decimal, localcontext
from fractions import Fraction
from html import escape

from supervisor.configuration import CLIENTS, MIXES, SHARDS

from . import SYNTHETIC_LABEL

COLORS = ("#156082", "#a94d00", "#50751d", "#824ea0")


def number(value, places=3):
    scaled = round(Fraction(value) * 10 ** places)
    whole, decimal = divmod(abs(scaled), 10 ** places)
    return f"{'-' if scaled < 0 else ''}{whole}.{decimal:0{places}d}"


def tick_label(value):
    if not value:
        return "0"
    if Fraction(1, 1000) <= value < 100000:
        return number(value, 3).rstrip("0").rstrip(".")
    fraction = Fraction(value)
    with localcontext(Context(prec=3)):
        decimal = Decimal(fraction.numerator) / Decimal(fraction.denominator)
        return format(decimal, ".2e")


def text(x, y, label, size=13, anchor="start"):
    return (f'<text x="{number(x)}" y="{number(y)}" font-size="{size}" '
            f'text-anchor="{anchor}">{escape(str(label))}</text>')


def line(x1, y1, x2, y2, color, width=1):
    return (f'<line x1="{number(x1)}" y1="{number(y1)}" x2="{number(x2)}" '
            f'y2="{number(y2)}" stroke="{color}" stroke-width="{width}"/>')


def panel(left, top, title, ticks, series, log_axis):
    x0, x1, y0, y1 = left + 65, left + 368, top + 30, top + 166
    values = [point[2] for _, points in series for point in points.values() if point is not None]
    high = max(values, default=0) or 1
    spacing = {tick: tick.bit_length() - 1 if log_axis else index
               for index, tick in enumerate(ticks)}
    span = (spacing[ticks[-1]] - spacing[ticks[0]]) or 1

    def x(tick):
        return x0 + Fraction((spacing[tick] - spacing[ticks[0]]) * (x1 - x0), span)

    def y(value):
        return y1 - (y1 - y0) * Fraction(value, high)

    items = [text(left + 17, top + 16, title, 14)]
    for step in range(5):
        value = Fraction(step, 4) * high
        ordinate = y(value)
        items.extend((line(x0, ordinate, x1, ordinate, "#d4dbe0"),
                      text(x0 - 6, ordinate + 4, tick_label(value), 10, "end")))
    for tick in ticks:
        items.append(text(x(tick), y1 + 16, tick, 11, "middle"))
    for index, (label, points) in enumerate(series):
        color = COLORS[index]
        prior = None
        for tick in ticks:
            point = points.get(tick)
            if point is None:
                prior = None
                continue
            median, lower, upper = point
            abscissa = x(tick) + Fraction(8 * index - 4 * (len(series) - 1), 3)
            ordinate = y(median)
            if prior is not None:
                items.append(line(*prior, abscissa, ordinate, color, 2))
            prior = abscissa, ordinate
            items.extend((line(abscissa, y(lower), abscissa, y(upper), color),
                          line(abscissa - 4, y(lower), abscissa + 4, y(lower), color),
                          line(abscissa - 4, y(upper), abscissa + 4, y(upper), color),
                          f'<circle cx="{number(abscissa)}" cy="{number(ordinate)}" r="3" fill="{color}"/>'))
        legend_x = left + 17 + 91 * index
        if len(series) > 1:
            items.extend((line(legend_x, top + 203, legend_x + 14, top + 203, color, 2),
                          text(legend_x + 18, top + 207, label, 11)))
    return items


def figure(title, unit, x_label, ticks, panels, synthetic, log_axis=True, dispersion=True):
    columns = min(3, len(panels))
    width, height = columns * 400, 110 + 222 * ((len(panels) + columns - 1) // columns)
    description = ("Median and IQR over five blocks per point" if dispersion else
                   "One completed run per block and shard count")
    spacing = "log₂ spacing" if log_axis else "equal spacing"
    items = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" role="img">',
             f"<title>{escape(title)}</title>",
             f'<rect width="{width}" height="{height}" fill="white"/>',
             '<g font-family="sans-serif" fill="#182632">',
             text(17, 26, title, 22),
             text(17, 48, f"{unit} vs {x_label} ({spacing}). {description}. Panel y scales vary.", 12)]
    if synthetic:
        items.append(text(17, 73, SYNTHETIC_LABEL, 14))
    for index, (label, series) in enumerate(panels):
        items.extend(panel(index % columns * 400, 95 + 222 * (index // columns),
                           label, ticks, series, log_axis))
    return "\n".join([*items, "</g>", "</svg>", ""])


def figures(configurations, pairs, runs, synthetic):
    key = lambda row: (row["distribution"], row["clients"], row["mix"], row["shards"])
    configs = {key(row): row for row in configurations}
    ratios = {key(row): row for row in pairs}

    def summary(source, factors, metric, divisor=1):
        values = source.get(factors)
        if values is None or values[metric + "_median"] is None:
            return None
        return tuple(Fraction(values[f"{metric}_{name}"], divisor) for name in ("median", "q1", "q3"))

    workloads = [(c, mix) for c in CLIENTS for mix in MIXES]
    throughput = "all_throughput_ops_s"

    def shard_panels(source, metric, divisor=1):
        return [(f"{c} clients, {mix} GET/SET", [("uniform", {
            shard: summary(source, ("uniform", c, mix, shard), metric, divisor) for shard in SHARDS
        })]) for c, mix in workloads]

    clients = [(f"{shard} shards, {mix} GET/SET", [("uniform", {
        c: summary(configs, ("uniform", c, mix, shard), throughput) for c in CLIENTS
    })]) for shard in SHARDS for mix in MIXES]
    hot = [(f"64 clients, {mix} GET/SET", [(label, {
        shard: summary(ratios, (label, 64, mix, shard), "speedup") for shard in SHARDS
    }) for label in ("uniform", "hot")]) for mix in MIXES]

    blocks = sorted({row["block_id"] for row in runs})
    observed = {(row["block_id"], *key(row)): row[throughput] for row in runs}
    dispersion = [(f"{distribution}, {c} clients, {mix} GET/SET", [
        (f"{shard} shards", {block: (observed[block, distribution, c, mix, shard],) * 3
                             for block in blocks if (block, distribution, c, mix, shard) in observed})
        for shard in SHARDS
    ]) for distribution, cases in (("uniform", workloads), ("hot", [(64, mix) for mix in MIXES]))
        for c, mix in cases]
    return {
        "uniform-throughput-by-shards.svg": figure("Uniform throughput by shard count", "Operations/s",
                                                  "shards", SHARDS, shard_panels(configs, throughput), synthetic),
        "uniform-throughput-by-clients.svg": figure("Uniform throughput by client count", "Operations/s",
                                                   "clients", CLIENTS, clients, synthetic),
        "paired-shard-speedup.svg": figure("Uniform paired shard speedup", "Ratio to 1 shard",
                                           "shards", SHARDS, shard_panels(ratios, "speedup"), synthetic),
        "hot-versus-uniform.svg": figure("Hot and uniform paired shard speedup", "Ratio to 1 shard",
                                        "shards", SHARDS, hot, synthetic),
        "uniform-p99-by-shards.svg": figure("Uniform run-level p99 latency", "Milliseconds",
                                           "shards", SHARDS, shard_panels(configs, "all_latency_p99_ns",
                                                                        1_000_000), synthetic),
        "throughput-by-block.svg": figure("Throughput dispersion across repetition blocks", "Operations/s",
                                         "repetition block", blocks, dispersion, synthetic, False, False),
    }
