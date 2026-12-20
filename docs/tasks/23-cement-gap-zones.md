# Tools G3a/G3b/G3c: crown border, tool compensation and gap zones

In the Inner surface step add: (a) a crown border (horizontal width with a per-material minimum, optional angled part) so the margin is never a knife edge; (b) mill tool compensation: given a tool diameter, open every inner concavity narrower than the tool; (c) show the gap / no-gap zones on the die as colours and let a brush edit them. Geometry in `dentcraft-design` with unit tests (compensated inner surface admits a sphere of the tool radius everywhere on synthetic geometry; border width respected).
