"""Cuts the two bundled fonts down to what Strata needs.

usage: make_fonts.py <Anybody[wdth,wght].ttf> <Geologica[CRSV,SHRP,slnt,wght].ttf> <out dir>
Needs fonttools. Both sources are on github.com/google/fonts under the OFL.
"""
import sys
from fontTools.subset import Options, Subsetter
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

ASCII = list(range(0x20, 0x7F))
DISPLAY = ASCII + [0xB0, 0xB7, 0x2013, 0x2019]
# Latin with Vietnamese, for file names. Other scripts fall back to the system's fonts.
TEXT = (
    ASCII
    + list(range(0xA0, 0x180))
    + [0x1A0, 0x1A1, 0x1AF, 0x1B0]
    + [0x300, 0x301, 0x303, 0x309, 0x323, 0x302, 0x306, 0x31B]
    + list(range(0x1EA0, 0x1EFA))
    + [0x2013, 0x2014, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2026, 0x20AB]
)


def cut(source, axes, chars, family, weight, out, tabular):
    font = instantiateVariableFont(TTFont(source), axes)
    if tabular:
        swap = {}
        for record in font["GSUB"].table.FeatureList.FeatureRecord:
            if record.FeatureTag == "tnum":
                for ix in record.Feature.LookupListIndex:
                    for table in font["GSUB"].table.LookupList.Lookup[ix].SubTable:
                        swap.update(getattr(table, "mapping", None) or table.ExtSubTable.mapping)
        for table in font["cmap"].tables:
            for code in range(0x30, 0x3A):
                if code in table.cmap:
                    table.cmap[code] = swap.get(table.cmap[code], table.cmap[code])
    options = Options()
    options.layout_features = ["kern", "mark", "mkmk", "ccmp"]
    options.hinting = False
    options.name_IDs = [0, 1, 2, 4, 6, 13, 14]
    options.notdef_outline = True
    options.drop_tables += ["STAT", "DSIG", "GDEF"] if not tabular else ["STAT", "DSIG"]
    subset = Subsetter(options)
    subset.populate(unicodes=chars)
    subset.subset(font)
    style = {400: "Regular", 600: "SemiBold", 800: "ExtraBold"}[weight]
    for record in font["name"].names:
        if record.nameID == 1:
            record.string = family
        elif record.nameID == 2:
            record.string = "Regular"
        elif record.nameID == 4:
            record.string = f"{family} {style}"
        elif record.nameID == 6:
            record.string = f"{family}-{style}"
    font["OS/2"].usWeightClass = weight
    font["OS/2"].usWidthClass = 5
    font.save(out)


anybody, geologica, out = sys.argv[1:]
cut(anybody, {"wdth": 80, "wght": 800}, DISPLAY, "Anybody", 800, f"{out}/Anybody.ttf", False)
for weight, name in ((400, "Regular"), (600, "SemiBold")):
    axes = {"wght": weight, "SHRP": 100, "CRSV": 0, "slnt": 0}
    cut(geologica, axes, TEXT, "Geologica", weight, f"{out}/Geologica-{name}.ttf", True)
