Records always carry every field, so `-h`, `-i` and `-T` never change what a pipeline sees; they shape only the table. At a terminal the table gives every field its column, humanises sizes and marks percentages.

Filesystems that report no size are omitted unless `-a`. On macOS `statvfs` reports one container-wide total shared by every APFS volume, so `used` is the container's, not the sealed system volume's.
