# Importing OpenDocument spreadsheets

Open an `.ods` file with File → Open, drag it onto GridCraft, or pass it to the CLI. GridCraft
imports worksheet data into a new workbook and shows a warning describing the conversion limits.

The import reads sheets, numbers, text, booleans, dates and times, repeated cells and rows, merged
cells, defined names and **live formulas**, translated from OpenFormula to GridCraft's syntax:
references, whole rows and columns, array formulas, functions under other names, other documents
(kept as external links with their cached values, not followed) and database ranges used in
formulas. The calculation settings (1904 dates, precision as shown, iteration) are read too.

A formula that can't be translated keeps its **last saved result** as a value, and so does one that
asks a PivotTable. The import warnings count these and any defined names left out.

Cell formatting is read with its styles' parents: fonts, fills, borders, alignment, protection and
number formats (a date in the locale's own order follows the reader's region), text with several
formats, the file's common styles as named cell styles, column widths, row heights, outline groups,
hidden rows, columns and sheets, sheet direction and tab colours. A blank stretch to the edge of the
sheet becomes the format of its row or column.

Links, notes, data validation, conditional formats (LibreOffice's own list, or the conditions of the
cells' styles), filters, sheet and workbook protection, print ranges, page setup, headers and
footers, page breaks, frozen panes, zoom, the active sheet and each sheet's cell and grid are read
too. A database range with filter buttons and a name becomes a table when its header can be a
table's. An Excel password that LibreOffice kept still opens the sheet; one it hashed in another way
is left out, and the sheet stays protected without it.

Charts are read with their series, titles, legend, axes, gridlines, labels, trendlines and error
bars, and the look the document gives them. Series drawn as lines over columns come after the
columns, the order LibreOffice writes. Images, lines, rectangles, ellipses, arrows and text boxes
are read too; the parts of a group become separate ones, a connector becomes a line, a block arrow
an arrow, and any other figure with text a rectangle. A figure without text that GridCraft can't
draw, and a shape drawn over a chart, are left out and counted.

Sparklines are read too, without the marks of their highest, lowest, first and last points.

A file with a password opens with it: the ones LibreOffice writes now (the whole package with
AES-256-GCM) and wrote before (each file with AES-256-CBC), and the Blowfish of Apache OpenOffice.
Saved as `.xlsx`, it keeps the password.

Form controls, PivotTables and other embedded objects are not read yet. What a file has and is left out is counted, one warning for each kind with the number first,
and by kind in `ReadReport::left_out`. GridCraft does not write ODS files.

Save opens Save As and suggests a new `.xlsx` file. The source ODS file is not used as the
workbook's save destination; requests to save to `.ods` return an error.

```sh
gridcraft-cli info source.ods
gridcraft-cli convert source.ods imported.xlsx
```

CLI import warnings go to stderr, leaving structured output on stdout available for scripts.
