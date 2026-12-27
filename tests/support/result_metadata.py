"""Plan metadata and cache lineage have distinct wire contracts in Asqueel 0.12."""

from dataclasses import asdict, fields


def plan_column(column):
    # Rust serializes cache origins alongside columns in the application API.
    # This is the only non-comparable field allowed by the plan fixture.
    omitted = {field.name for field in fields(column) if not field.compare}
    assert omitted == {"origin"}, omitted
    data = asdict(column)
    data.pop("origin")
    assert set(data) == {"name", "source", "dtype", "ui", "encrypted"}
    return data


def application_column(column):
    # Driver comparisons include origin. Rust identifies scopes with strings,
    # while Python also uses integers for the SELECT number.
    data = asdict(column)
    origin = data.get("origin")
    if origin is not None:
        assert origin["source"] and origin["scope"]
        assert all(type(item) in (str, int) for item in origin["scope"])
        origin["scope"] = tuple(map(str, origin["scope"]))
    return data
