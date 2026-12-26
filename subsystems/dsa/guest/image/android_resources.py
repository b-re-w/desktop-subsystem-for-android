"""Android's compiled resources as every script of the image reads them: the parts of a resource
table (resources.arsc) and of a compiled XML file."""
import struct

# A compiled resource table (resources.arsc): a table chunk holding a string pool and one
# package chunk per package. A package holds its type names and its entry names (key
# strings), then per type a spec chunk with a flag word per entry (whether the entry is
# public among them) and a type chunk per configuration, each with an offset per entry.
# framework-res keeps its private attributes in a type of their own, ARSC_PRIVATE_ATTR, so
# the public ones keep their ids.
ARSC_TABLE = 0x0002
ARSC_PACKAGE = 0x0200
ARSC_TYPE = 0x0201
ARSC_TYPE_SPEC = 0x0202
ARSC_SPEC_PUBLIC = 0x40000000
ARSC_PRIVATE_ATTR = "^attr-private"
ARSC_TYPE_SPARSE = 0x01
ARSC_TYPE_OFFSET16 = 0x02
ARSC_ENTRY_COMPLEX = 0x0001
ARSC_ENTRY_COMPACT = 0x0008
ARSC_NO_ENTRY = 0xFFFFFFFF
ARSC_NO_ENTRY16 = 0xFFFF


def arsc_entry_offsets(table, at, flags, count):
    """The index and offset of each entry a type chunk holds, from its offset array at `at`."""
    if flags & ARSC_TYPE_SPARSE:
        pairs = [struct.unpack_from("<HH", table, at + 4 * i) for i in range(count)]
        return [(index, 4 * offset) for index, offset in pairs]
    if flags & ARSC_TYPE_OFFSET16:
        offsets = struct.unpack_from(f"<{count}H", table, at)
        return [(index, 4 * offset) for index, offset in enumerate(offsets) if offset != ARSC_NO_ENTRY16]
    offsets = struct.unpack_from(f"<{count}I", table, at)
    return [(index, offset) for index, offset in enumerate(offsets) if offset != ARSC_NO_ENTRY]


ARSC_TYPE_DIMENSION = 0x05
ARSC_UNIT_DIP = 1
BASE_DENSITY = 160  # the density at which a dp is one pixel
ARSC_CONFIG_DENSITY = 14  # where the density sits in a type chunk's configuration
ARSC_CONFIG_SMALLEST_WIDTH = 30  # where the smallest screen width in dp sits there


def complex_dimension(data):
    """The value and unit of a compiled dimension (Android's complex value format): a signed
    24-bit mantissa, a radix and a unit."""
    mantissa = struct.unpack("<i", struct.pack("<I", data & 0xFFFFFF00))[0] / 256
    return mantissa / (1 << (0, 7, 15, 23)[(data >> 4) & 3]), data & 0xF


# Android's compiled XML (ResXMLTree): a file of chunks, each with a type, a header size and
# a size. The tree is a string pool, a resource map, then one node chunk per namespace,
# element start, element end and text.
XML_FILE = 0x0003
XML_STRING_POOL = 0x0001
XML_RESOURCE_MAP = 0x0180
XML_START_ELEMENT = 0x0102
XML_END_ELEMENT = 0x0103
XML_NO_INDEX = 0xFFFFFFFF
XML_TYPE_STRING = 0x03
XML_UTF8 = 0x100


def _utf8(data):
    """The text of a string pool's UTF-8. One of a 16-bit pool that was made UTF-8 later can have a
    character beyond the first 65536 as two halves, which Python takes for no UTF-8."""
    try:
        return data.decode("utf-8")
    except UnicodeDecodeError:
        halves = data.decode("utf-8", "surrogatepass")
        return halves.encode("utf-16-le", "surrogatepass").decode("utf-16-le", "replace")


def xml_strings(axml, offset):
    """The strings of the compiled XML string pool at `offset`."""
    _, header_size, _, count, _, flags, strings_start, _ = struct.unpack_from("<HHIIIIII", axml, offset)
    utf8 = flags & XML_UTF8
    strings = []
    for i in range(count):
        (start,) = struct.unpack_from("<I", axml, offset + header_size + 4 * i)
        at = offset + strings_start + start
        if utf8:
            # The length in characters, then in bytes; each is one byte, or two with the high bit set.
            for _ in range(2):
                length = axml[at]
                at += 1
                if length & 0x80:
                    length = ((length & 0x7F) << 8) | axml[at]
                    at += 1
            strings.append(_utf8(axml[at:at + length]))
        else:
            (length,) = struct.unpack_from("<H", axml, at)
            at += 2
            if length & 0x8000:
                (low,) = struct.unpack_from("<H", axml, at)
                length = ((length & 0x7FFF) << 16) | low
                at += 2
            strings.append(axml[at:at + 2 * length].decode("utf-16-le"))
    return strings
