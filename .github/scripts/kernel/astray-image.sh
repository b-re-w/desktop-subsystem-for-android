#!/usr/bin/env bash
# astray-image.sh <kernel image> <copy>: a copy of the image whose note says that the kernel's
# memory may begin at any multiple of 64 KiB, so that the host puts it at any such place.
set -eu
perl -e '
  binmode STDIN; binmode STDOUT; local $/; my $image = <STDIN>;
  my $note = pack("V3a4", 4, 8, 1, "DSX");
  my $at = index($image, $note);
  die "the image has no note about its largest block\n" if $at < 0;
  my $block = unpack("Q<", substr($image, $at + 16, 8));
  die "the largest block is $block bytes, which every host aligns to\n" if $block <= 65536;
  print STDERR "the largest block of pages is $block bytes\n";
  substr($image, $at + 16, 8) = pack("Q<", 65536);
  print $image;
' < "$1" > "$2"
