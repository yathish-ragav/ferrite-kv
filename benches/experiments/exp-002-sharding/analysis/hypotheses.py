"""Frozen directional contrasts on five matched repetition blocks."""

from decimal import Context, localcontext
from fractions import Fraction

from supervisor.configuration import MIXES, require

from .statistics import describe


def evaluate(pairs):
    lookup = {(row["block_id"], row["distribution"], row["clients"], row["mix"], row["shards"]):
              row["speedup"] for row in pairs}
    blocks = sorted({row["block_id"] for row in pairs})
    require(len(blocks) == 5, "hypotheses require five paired blocks")

    def speedup(block, shards=16, mix="100/0", distribution="uniform", clients=64):
        return lookup[block, distribution, clients, mix, shards]

    h1 = [speedup(block) for block in blocks]
    h2 = [speedup(block, mix="50/50") - speedup(block) for block in blocks]
    h3 = [[speedup(block, mix=mix, distribution="hot") - speedup(block, mix=mix)
           for block in blocks] for mix in MIXES]
    h4 = [speedup(block, 64, clients=1) for block in blocks]
    h5_ratios = [speedup(block, 64) / speedup(block) / speedup(block, 4) for block in blocks]
    with localcontext(Context(prec=60)) as context:
        # ln of the exact combined ratio preserves ties and avoids subtracting
        # two separately rounded logarithms. Convert back for exact summaries.
        h5 = [Fraction(context.ln(context.divide(value.numerator, value.denominator)))
              for value in h5_ratios]
    return [
        row("H1", "uniform, 64 clients, 100/0, 16 versus 1 shard", "paired ratio", 1, 1, blocks, h1),
        row("H2", "uniform, 64 clients, 16 versus 1 shard, 50/50 minus 100/0",
            "difference of paired ratios", -1, 0, blocks, h2),
        *(row(f"H3 {mix}", f"64 clients, {mix}, 16 versus 1 shard, hot minus uniform",
              "difference of paired ratios", -1, 0, blocks, effects) for mix, effects in zip(MIXES, h3)),
        row("H4", "uniform, 1 client, 100/0, 64 versus 1 shard", "paired ratio", -1, 1, blocks, h4),
        row("H5", "uniform, 64 clients, 100/0, log(T64/T16) minus log(T4/T1)",
            "natural-log difference", -1, 0, blocks, h5),
    ]


def row(name, factors, units, sign, null, blocks, effects):
    directions = [((value > null) - (value < null)) * sign for value in effects]
    agree, contrary, ties = (directions.count(state) for state in (1, -1, 0))
    label = ("directionally consistent" if agree == 5 else
             "directionally contrary" if contrary == 5 else "mixed or inconclusive")
    return {"hypothesis": name, "factors": factors, "effect_units": units,
            "expected_relation": "greater" if sign == 1 else "less", "reference": null,
            "effect_by_block": dict(zip(blocks, effects)), "effect": describe(effects),
            "agree": agree, "contrary": contrary, "ties": ties, "assessment": label,
            "limitations": "Five paired blocks, descriptive direction only. The contrast does not "
                           "identify a bottleneck or establish statistical significance."}
