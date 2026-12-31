args <- commandArgs(trailingOnly = TRUE)
grid <- args[1]
level <- as.numeric(args[2])
n <- file.size(args[3]) / 16
input <- file(args[3], "rb")
lat <- readBin(input, "double", n)
lon <- readBin(input, "double", n)
close(input)
kernel <- if (grid == "h3") {
  function() h3r::latLngToCell(lat, lon, level)
} else {
  function() s2::s2_cell_parent(s2::as_s2_cell(s2::s2_lnglat(lon, lat)), level)
}
expected <- kernel()
for (i in seq_len(9)) {
  start <- Sys.time()
  result <- kernel()
  dt <- as.numeric(difftime(Sys.time(), start, units = "secs"))
  stopifnot(identical(result, expected))
  cat(sprintf("%.0f\n", dt * 1e9))
}
writeLines(as.character(result), args[4])
