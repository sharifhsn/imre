# User IntEnum classes: literal, negative and auto() values, used as ints.
import enum


class ParameterSource(enum.IntEnum):
    COMMANDLINE = enum.auto()
    ENVIRONMENT = enum.auto()
    DEFAULT = enum.auto()
    DEFAULT_MAP = enum.auto()
    PROMPT = enum.auto()

    def is_explicit(self) -> bool:
        return self is ParameterSource.COMMANDLINE or self is ParameterSource.PROMPT


class TLSVersion(enum.IntEnum):
    MINIMUM_SUPPORTED = -2
    TLSv1_2 = 0x0303
    TLSv1_3 = 0x0304
    MAXIMUM_SUPPORTED = -1
    LATEST = TLSv1_3
    NINE = 9
    TEN = 10

    @property
    def label(self) -> str:
        return self.name.replace("_", ".")


def allowed(version: TLSVersion, minimum: TLSVersion) -> bool:
    return version >= minimum


source = ParameterSource.ENVIRONMENT
print("auto values:", [int(member) for member in ParameterSource])
print("as int:", source == 2, source + 1, source * 10, -source, source / 2, source.value)
print("ordering:", ParameterSource.COMMANDLINE < ParameterSource.DEFAULT, source > 1)
print("sorted:", [member.name for member in sorted([ParameterSource.PROMPT, ParameterSource.COMMANDLINE])])
print("numeric order:", [member.name for member in sorted([TLSVersion.TEN, TLSVersion.NINE, TLSVersion.MINIMUM_SUPPORTED, TLSVersion.MAXIMUM_SUPPORTED])])
print("display:", repr(source), str(source), f"{source}", [source])
print("lookup:", source.name, ParameterSource(5).name, ParameterSource["PROMPT"].value)
print("method:", [member.is_explicit() for member in ParameterSource])
print("alias:", TLSVersion.LATEST.name, TLSVersion.LATEST is TLSVersion.TLSv1_3, len([member for member in TLSVersion]))
print("negative:", TLSVersion.MINIMUM_SUPPORTED.value, repr(TLSVersion.MAXIMUM_SUPPORTED))
print("compare:", TLSVersion.TLSv1_2 < TLSVersion.TLSv1_3, TLSVersion.TLSv1_3 == 772)
print("allowed:", allowed(TLSVersion.TLSv1_2, TLSVersion.TLSv1_3), allowed(TLSVersion.TLSv1_3, TLSVersion.TLSv1_2))
print("property:", TLSVersion.TLSv1_3.label, TLSVersion(0x0303).label)
try:
    TLSVersion(0x0300)
except ValueError as error:
    print("unknown:", error)
