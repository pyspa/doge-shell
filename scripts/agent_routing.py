#!/usr/bin/env python3
"""Deterministic pre-edit router: task text/paths -> narrow skills.

No LLM, no embeddings, no network. This module is pure logic (no I/O
except ``load_routes`` reading the manifest); the CLI wrapper lives in
``scripts/agent-context.py``.

Scoring (deterministic):

  - exact path match   +120
  - path prefix match  +100
  - multi-word term     +30
  - single token term   +10

Longer phrases take precedence over terms they contain in other routes.
Single generic words (``job``, ``process``, ``shell``, ...) score nothing
on their own, so a vague topic falls back to ``repo-general`` instead of
over-routing. Results sort by score descending, ties by route id lexical
order; the top 2 win, stretching to 3 only on a tie at the boundary.
"""

from __future__ import annotations

import json
import re
from pathlib import Path

EXACT_PATH_SCORE = 120
PATH_PREFIX_SCORE = 100
MULTI_WORD_TERM_SCORE = 30
SINGLE_TERM_SCORE = 10
MAX_ROUTES = 2

# Generic words that must not route on their own. They appear in almost
# every shell task ("shell exits with an error"), so matching them would
# fan every vague topic out to several skills.
STOPWORDS = frozenset(
    {
        "job",
        "jobs",
        "process",
        "processes",
        "shell",
        "command",
        "commands",
        "test",
        "tests",
        "code",
        "file",
        "files",
        "error",
        "errors",
        "bug",
        "fix",
        "fail",
        "doge",
        "dogesh",
        "doge-shell",
    }
)

FALLBACK_ROUTE = {
    "id": "repo-general",
    "risk": "normal",
    "skills": ["doge-shell-repo"],
    "references": ["docs/ai/skills/doge-shell-repo/references/task-map.md"],
}


def skill_path(name: str) -> str:
    """Canonical repository path, independent of agent skill discovery."""
    return f"docs/ai/skills/{name}/SKILL.md"


def skill_entry(name: str) -> dict[str, str]:
    return {"name": name, "path": skill_path(name)}


def load_routes(manifest_path: str | Path) -> dict:
    """Read and JSON-parse the routing manifest."""
    with open(manifest_path, encoding="utf-8") as handle:
        return json.load(handle)


def normalize_topic(topic: str) -> str:
    """Case-fold a topic for substring matching."""
    return topic.casefold()


def normalize_path(raw: str) -> str:
    """Repo-relative forward-slash path (strips leading ./ and /)."""
    text = raw.replace("\\", "/").strip()
    while text.startswith("./"):
        text = text[2:]
    return text.lstrip("/")


def is_multi_word(term: str) -> bool:
    return " " in term.strip() and len(term.strip().split()) > 1


def term_pattern(term: str) -> re.Pattern[str]:
    """Bound short names and English phrases while allowing adjacent CJK text."""
    pattern = re.escape(term.casefold())
    if term.isascii() and (is_multi_word(term) or (term.isalpha() and len(term) <= 4)):
        pattern = rf"(?<!\w){pattern}(?!\w)"
    return re.compile(pattern, re.ASCII)


def topic_terms(routes: list[dict], topic: str) -> dict[str, list[str]]:
    """Score each term once if any occurrence is independent of other routes."""
    hits = [
        (route["id"], term, match.start(), match.end())
        for route in routes
        for term in route.get("terms", [])
        if term and term.casefold().strip() not in STOPWORDS
        for match in term_pattern(term).finditer(topic)
    ]
    matches = {route["id"]: [] for route in routes}
    for owner, term, start, end in hits:
        if term in matches[owner]:
            continue
        # Only the exact occurrence inside another phrase is redundant.
        # In "user completion and fuser completion" keep the second completion.
        covered = any(
            other != owner and left <= start and end <= right and right - left > end - start
            for other, _, left, right in hits
        )
        if not covered:
            matches[owner].append(term)
    return matches


def score_route(route: dict, terms: list[str], paths: list[str]) -> tuple[int, list[str]]:
    """Score matched terms and independent path hints."""
    score = sum(MULTI_WORD_TERM_SCORE if is_multi_word(term) else SINGLE_TERM_SCORE for term in terms)
    matched_paths: list[str] = []

    for exact in route.get("exact_paths", []):
        norm = normalize_path(exact)
        if norm and norm in paths:
            score += EXACT_PATH_SCORE
            matched_paths.append(norm)

    for prefix in route.get("path_prefixes", []):
        norm = normalize_path(prefix)
        if not norm:
            continue
        if not norm.endswith("/"):
            norm += "/"
        for candidate in paths:
            if candidate.startswith(norm) and candidate not in matched_paths:
                score += PATH_PREFIX_SCORE
                matched_paths.append(candidate)

    return score, matched_paths


def route_context(
    manifest: dict,
    topic: str = "",
    paths: list[str] | tuple[str, ...] = (),
    limit: int = MAX_ROUTES,
) -> dict:
    """Route a task to narrow skills. Pure function of its inputs."""
    routes = manifest.get("routes", [])
    matches = topic_terms(routes, normalize_topic(topic))
    wanted = [normalize_path(path) for path in paths]

    scored = []
    for route in routes:
        terms = matches[route["id"]]
        score, matched = score_route(route, terms, wanted)
        if score > 0:
            scored.append(
                {
                    "id": route["id"],
                    "score": score,
                    "matched_terms": sorted(set(terms)),
                    "matched_paths": sorted(set(matched)),
                    "skills": [skill_entry(name) for name in route.get("skills", [])],
                    "references": list(route.get("references", [])),
                    "risk": route.get("risk", "normal"),
                }
            )

    scored.sort(key=lambda entry: (-entry["score"], entry["id"]))
    picked = list(scored[:limit])
    # A tie at the boundary stretches to one extra route, never more.
    if len(scored) > limit and scored[limit]["score"] == scored[limit - 1]["score"]:
        picked.append(scored[limit])

    if not picked:
        picked = [
            {
                "id": FALLBACK_ROUTE["id"],
                "score": 0,
                "matched_terms": [],
                "matched_paths": [],
                "skills": [skill_entry(name) for name in FALLBACK_ROUTE["skills"]],
                "references": list(FALLBACK_ROUTE["references"]),
                "risk": FALLBACK_ROUTE["risk"],
            }
        ]

    risk = "high" if any(entry["risk"] == "high" for entry in picked) else "normal"
    return {"risk": risk, "routes": picked}


def validate_manifest(manifest: dict, repo_root: str | Path) -> list[str]:
    """Check manifest shape and that skills/references/paths still exist."""
    errors: list[str] = []
    root = Path(repo_root)

    if manifest.get("version") != 1:
        errors.append(f"unsupported manifest version: {manifest.get('version')!r}")

    routes = manifest.get("routes")
    if not isinstance(routes, list) or not routes:
        return errors + ["manifest has no routes"]

    seen: set[str] = set()
    for index, route in enumerate(routes):
        where = f"routes[{index}]"
        route_id = route.get("id", f"<missing #{index}>")
        if route.get("id") in seen:
            errors.append(f"duplicate route id: {route.get('id')!r}")
        seen.add(route.get("id"))

        for key in ("terms", "exact_paths", "path_prefixes", "skills", "references"):
            if not isinstance(route.get(key), list):
                errors.append(f"{where} ({route_id}): {key!r} must be a list")
        if route.get("risk") not in ("high", "normal"):
            errors.append(f"{where} ({route_id}): risk must be high|normal")

        for skill in route.get("skills", []):
            skill_file = root / skill_path(skill)
            if not skill_file.is_file():
                errors.append(f"{where} ({route_id}): unknown skill {skill!r}")
        for reference in route.get("references", []):
            if (root / reference).is_file():
                continue
            errors.append(f"{where} ({route_id}): missing reference {reference!r}")
        for exact in route.get("exact_paths", []):
            if (root / exact).exists():
                continue
            errors.append(f"{where} ({route_id}): missing exact path {exact!r}")
        for prefix in route.get("path_prefixes", []):
            if (root / prefix).is_dir():
                continue
            errors.append(f"{where} ({route_id}): path prefix is not a directory {prefix!r}")

    return errors
