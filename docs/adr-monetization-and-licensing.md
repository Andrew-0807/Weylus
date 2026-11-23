# ADR: Monetization Strategy & Licensing Constraints

## Status
Proposed

## Context
Evaluating whether to sell the Weylus fork as a commercial product or distribute it as free software.

## Constraints
1. Legal: Upstream Weylus is licensed under GNU AGPLv3. All modifications and linked server binaries must remain AGPLv3. Source code must remain accessible. Proprietary closed-source distribution is legally prohibited without a clean-room rewrite.
2. Market: Users pay for low latency and stylus precision (SuperDisplay proved strong willingness to pay a one-time fee of $10-$15). Users violently reject recurring subscriptions (Duet Display).

## Options
- O1: Paid Store Distribution (Recommended). Sell pre-built binaries on Google Play and Microsoft Store for a one-time fee ($5 to $10). Source remains open under AGPLv3. Monetizes convenience, auto-updates, and plug-and-play setup.
- O2: Completely Free + Sponsorships. Distribute binaries on GitHub Releases at no charge; rely on GitHub Sponsors or donation links. Maximizes adoption, minimal direct revenue.
- O3: Proprietary Clean-Room Rewrite. Re-implement the driver, encoder, and protocol from scratch to escape AGPLv3. High engineering effort with negative ROI compared to store distribution.

## Decision
Adopt O1. Keep source AGPLv3 on GitHub, package frictionless signed binaries and the Android companion app on official app stores for a one-time purchase.
