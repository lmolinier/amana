#!/usr/bin/env python3
"""Builds app/src/main/res/raw/land.bin, the world map the places screen draws, from Natural Earth
(public domain, https://www.naturalearthdata.com/): 1:50m land polygons and land borders.

    curl -LO https://raw.githubusercontent.com/nvkelso/natural-earth-vector/master/geojson/ne_50m_land.geojson
    curl -LO https://raw.githubusercontent.com/nvkelso/natural-earth-vector/master/geojson/ne_50m_admin_0_boundary_lines_land.geojson
    python3 make-land.py ne_50m_land.geojson ne_50m_admin_0_boundary_lines_land.geojson ../app/src/main/res/raw/land.bin

Format: "AMLD1", then for each path: kind (0 land ring, 1 border line), number of points (varint),
then the points as zigzag varint deltas of (longitude, latitude) in thousandths of a degree.
"""
import json, struct, sys

TOLERANCE = 0.02  # degrees: ~2 km, below what a phone screen shows at world or country scale


def varint(n, out):
    while n >= 0x80:
        out.append((n & 0x7F) | 0x80)
        n >>= 7
    out.append(n)


def zigzag(n):
    return (n << 1) ^ (n >> 63)


def simplify(points, tol):
    """Douglas-Peucker, iterative."""
    if len(points) < 3:
        return points
    keep = [False] * len(points)
    keep[0] = keep[-1] = True
    stack = [(0, len(points) - 1)]
    while stack:
        a, b = stack.pop()
        (ax, ay), (bx, by) = points[a], points[b]
        dx, dy = bx - ax, by - ay
        norm = (dx * dx + dy * dy) ** 0.5
        far, at = 0.0, -1
        for i in range(a + 1, b):
            px, py = points[i]
            d = abs(dy * (px - ax) - dx * (py - ay)) / norm if norm else ((px - ax) ** 2 + (py - ay) ** 2) ** 0.5
            if d > far:
                far, at = d, i
        if far > tol:
            keep[at] = True
            stack += [(a, at), (at, b)]
    return [p for p, k in zip(points, keep) if k]


def paths(geojson, kind):
    for f in json.load(open(geojson))["features"]:
        g = f["geometry"]
        if g["type"] == "Polygon":
            lines = g["coordinates"]
        elif g["type"] == "MultiPolygon":
            lines = [r for poly in g["coordinates"] for r in poly]
        elif g["type"] == "LineString":
            lines = [g["coordinates"]]
        elif g["type"] == "MultiLineString":
            lines = g["coordinates"]
        else:
            continue
        for line in lines:
            pts = simplify([(p[0], p[1]) for p in line], TOLERANCE)
            if len(pts) >= (4 if kind == 0 else 2):
                yield kind, pts


out = bytearray(b"AMLD1")
count = 0
body = bytearray()
for kind, src in ((0, sys.argv[1]), (1, sys.argv[2])):
    for k, pts in paths(src, kind):
        body.append(k)
        varint(len(pts), body)
        x = y = 0
        for lon, lat in pts:
            nx, ny = round(lon * 1000), round(lat * 1000)
            varint(zigzag(nx - x), body)
            varint(zigzag(ny - y), body)
            x, y = nx, ny
        count += 1
out += struct.pack(">I", count) + body
open(sys.argv[3], "wb").write(out)
print(count, "paths,", len(out), "bytes")
