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

Charts, images and other features are not read yet. GridCraft does not write ODS files.

Save opens Save As and suggests a new `.xlsx` file. The source ODS file is not used as the
workbook's save destination; requests to save to `.ods` return an error.

```sh
gridcraft-cli info source.ods
gridcraft-cli convert source.ods imported.xlsx
```

CLI import warnings go to stderr, leaving structured output on stdout available for scripts.
