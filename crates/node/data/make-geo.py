#!/usr/bin/env python3
"""Builds geo.tsv, the places the node can name a position with, without any network or service.

Cities: GeoNames, cities of 15000 people and more (CC BY 4.0, https://www.geonames.org/).
Countries, in English and in French: Natural Earth (public domain) and GeoNames.

    curl -LO https://download.geonames.org/export/dump/cities15000.zip && unzip cities15000.zip
    curl -LO https://download.geonames.org/export/dump/countryInfo.txt
    curl -LO https://raw.githubusercontent.com/nvkelso/natural-earth-vector/master/geojson/ne_50m_admin_0_countries.geojson
    python3 make-geo.py cities15000.txt countryInfo.txt ne_50m_admin_0_countries.geojson geo.tsv

Lines: `C<TAB>cc<TAB>english<TAB>french` and `P<TAB>name<TAB>lat<TAB>lon<TAB>cc<TAB>population<TAB>aliases`
(aliases: other names of the big cities, in Latin letters, so that "Londres" finds London).
"""
import json, re, sys, unicodedata


def fold(s):
    s = unicodedata.normalize("NFKD", s.lower())
    return "".join(c for c in s if not unicodedata.combining(c))


cities, info, countries, out = sys.argv[1:5]
names = {}
for line in open(info, encoding="utf-8"):
    if line.startswith("#"):
        continue
    f = line.rstrip("\n").split("\t")
    if len(f) > 4:
        names[f[0]] = [f[4], f[4]]
for ft in json.load(open(countries, encoding="utf-8"))["features"]:
    p = ft["properties"]
    cc = p.get("ISO_A2_EH") or p.get("ISO_A2")
    if cc and cc != "-99":
        names[cc] = [p.get("NAME_EN") or p["NAME"], p.get("NAME_FR") or p.get("NAME_EN") or p["NAME"]]

rows = []
used = set()
for line in open(cities, encoding="utf-8"):
    f = line.rstrip("\n").split("\t")
    name, lat, lon, cc, pop = f[1], f[4], f[5], f[8], int(f[14] or 0)
    aliases = ""
    if pop >= 500_000:
        own = fold(name)
        seen = []
        for a in f[3].split(","):
            fa = fold(a)
            if fa != own and fa not in seen and re.fullmatch(r"[a-z][a-z .'-]{2,30}", fa):
                seen.append(fa)
        aliases = " ".join(seen[:40]).replace(" ", "_")
    used.add(cc)
    rows.append((name, lat, lon, cc, pop, aliases))

# GeoNames lists the districts of some cities as cities of their own ("Paris 04 Hôtel-de-Ville"):
# they are left out when the city itself is in the list.
known = {r[0] for r in rows}
rows = [r for r in rows if not (re.match(r"^(.+?) \d{1,2}(\b|e|er)", r[0]) and re.match(r"^(.+?) \d", r[0]).group(1) in known)]

with open(out, "w", encoding="utf-8") as o:
    for cc in sorted(used):
        en, fr = names.get(cc, [cc, cc])
        o.write(f"C\t{cc}\t{en}\t{fr}\n")
    for name, lat, lon, cc, pop, aliases in rows:
        o.write(f"P\t{name}\t{float(lat):.4f}\t{float(lon):.4f}\t{cc}\t{pop}\t{aliases}\n")
print(len(rows), "cities,", len(used), "countries")
