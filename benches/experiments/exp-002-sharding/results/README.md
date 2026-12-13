# EXP-002 results

The supervisor writes raw evidence to an explicitly supplied external
directory. A new campaign directory is allocated exclusively for each
execution, including correctness-only smoke. Keep its frozen files,
attempts, journals and checksum seals together for integrity checks and
independent review.

Correctness smoke records are permanently ineligible for performance
analysis. Pilot qualification evidence belongs to a separate campaign
from any future primary dataset. Pilot and primary execution are gated
in supervisor v1.

Only reviewed artifacts will be retained here in a later increment.
The [results schema](../schema/results-v1.md) defines the evidence layout.
