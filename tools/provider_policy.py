"""Resolve an audited module or an exact named generic-engine endpoint."""

GENERIC_MODULES = {"mediawiki", "json_engine", "xpath"}


def review_for(engine: dict, policy: dict) -> dict:
    module = policy.get("providers", {}).get(engine.get("engine", engine["name"]), {})
    if module.get("standard_allowed") is False:
        return module
    named = policy.get("engines", {}).get(engine["name"])
    if named is not None:
        return named
    return module


def adapter_source(root, module):
    # Named adapters whose Rust module filename differs from the settings type.
    module = {
        "wikipedia_entities": "wikipedia",
        "wikipedia_any": "wikipedia",
        "500px": "five_hundred_px",
        "9gag": "nine_gag",
        "1337x": "r1337x",
        "360search_videos": "r360search_videos",
    }.get(module, module)
    return root / "src/engines" / f"{module}.rs"
