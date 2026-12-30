"""List Sway 1.12+ window handles for the guarded screenshot and click scripts."""
import json
import sys


def windows(node):
    handle = node.get("foreign_toplevel_identifier")
    if handle:
        yield dict(id=handle, pid=node.get("pid"), app_id=node.get("app_id"),
                   title=node.get("name"), focused=node.get("focused"), rect=node["rect"])
    for child in node.get("nodes", []) + node.get("floating_nodes", []):
        yield from windows(child)


json.dump(list(windows(json.load(sys.stdin))), sys.stdout)
