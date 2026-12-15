"""Translate Create's Ponder storyboards (Java, MIT) into `create/src/engine/src/ponder/storyboards.rs`.

Takes a Create checkout at `mc1.21.1-6.0.10`, the matching jar, and the Python packages `tree-sitter` and
`tree-sitter-java`. The jar's schematics give the sizes and blocks the Java asks for, and its language file tells which
key each caption has; neither goes into the output, which holds only instructions, ids and keys.

Adapted from leanwrldd's Create-Horizon (MIT), https://github.com/leanwrldd/Create-Horizon.
"""

import argparse
import gzip
import os
import sys
from collections import Counter
from itertools import product
import json
from pathlib import Path
import re
import struct


def walk(node):
    if node is None:
        return
    for child in node.named_children:
        yield from walk(child)
    yield node


def field(node, name):
    return node.child_by_field_name(name) if node is not None else None


def text(node):
    return node.text.decode("utf-8") if node is not None else ""


def invocation(node):
    return text(field(node, "name")), field(node, "object"), field(node, "arguments").named_children


def java_string(node):
    source = text(node)
    if node is not None and node.type == "string_literal":
        return json.loads(source)
    return None


COLORS = "white orange magenta light_blue yellow lime pink gray light_gray cyan purple blue brown green red black".split()
DYED = {
    "DYED_VALVE_HANDLES": "valve_handle",
    "PACKAGE_POSTBOXES": "postbox",
    "TABLE_CLOTHS": "table_cloth",
    "SEATS": "seat",
    "NIXIE_TUBES": "nixie_tube",
    "DYED_SAILS": "sail",
}


# `FactoryGaugeScenes`' own helpers: the verb of a `panel` row, and the value the helper sets if it isn't given one.
PANEL_HELPERS = {
    "setPanelItem": ("item", None),
    "setPanelPowered": ("powered", None),
    "setPanelVisible": ("visible", None),
    "setPanelPassive": ("count", 0),
    "setPanelSatisfied": ("count", 1),
    "setPanelNotSatisfied": ("count", 2),
    "flash": ("flash", None),
    "removePanelConnections": ("clear", None),
    "addPanelConnection": ("join", None),
    "setArrowMode": ("bend", None),
}
PANEL_SLOTS = ["top_left", "top_right", "bottom_left", "bottom_right"]


class Registry:
    def __init__(self, create):
        self.ids = {}
        for owner in ("AllBlocks", "AllItems"):
            source = (create / f"{owner}.java").read_text(encoding="utf-8")
            for part in re.split(r";", source):
                match = re.search(r'\b([A-Z][A-Z0-9_]+)\s*=\s*[\s\S]*?\.(?:block|item)\(\s*"([^"]+)"', part)
                if match:
                    self.ids[f"{owner}.{match[1]}"] = f"create:{match[2]}"

    def items(self, node):
        source = text(node)
        if source.startswith("TrackMaterial.allBlocks("):
            return ["create:track"]
        match = re.match(r"^(AllBlocks|AllItems|Blocks|Items)\.([A-Z][A-Z0-9_]+)", source)
        if not match:
            return []
        owner, name = match.groups()
        if owner in ("Blocks", "Items"):
            return [f"minecraft:{name.lower()}"]
        if name in DYED:
            color = re.search(r"DyeColor\.([A-Z_]+)", source)
            return [f"create:{value}_{DYED[name]}"
                    for value in ([color[1].lower()] if color else COLORS)]
        return [self.ids.get(match[0], f"create:{name.lower()}")]


def method_calls(node, name):
    return (child for child in walk(node)
            if child.type == "method_invocation" and text(field(child, "name")) == name)


def registrations(root, registry):
    rows = {}
    for call in method_calls(root, "addStoryBoard"):
        _, target, args = invocation(call)
        selected = next(method_calls(target, "forComponents"), None)
        if selected is None:
            selected_items, args = args[:1], args[1:]
        else:
            selected_items = invocation(selected)[2]
        path = java_string(args[0])
        reference = text(args[1])
        if not path or "::" not in reference:
            raise ValueError(f"Unsupported storyboard registration: {text(call)}")
        items = [item for node in selected_items for item in registry.items(node)]
        if not items:
            raise ValueError(f"Storyboard without components: {path}")
        row = rows.setdefault((path, reference), {"path": path, "items": [], "tags": []})
        row["items"] = list(dict.fromkeys(row["items"] + items))
        row["tags"] = list(dict.fromkeys(row["tags"] + [text(a).split(".")[-1] for a in args[2:]]))
    return rows


def tags(root, registry):
    rows = {}
    names = {}
    for node in walk(root):
        if node.type == "variable_declarator":
            value = field(node, "value")
            if value is not None and value.type == "method_invocation":
                name, _, args = invocation(value)
                if name == "loc" and args:
                    names[text(field(node, "name"))] = java_string(args[0])
        if node.type != "expression_statement":
            continue
        calls = [n for n in walk(node) if n.type == "method_invocation"]
        registration = next((n for n in calls if text(field(n, "name")) == "registerTag"), None)
        if registration:
            name = text(invocation(registration)[2][0])
            args_by_name = {invocation(n)[0]: invocation(n)[2] for n in calls}
            item_args = args_by_name["item"]
            item = registry.items(item_args[0])[0]
            rows[name] = {
                "id": names[name],
                "icon": item,
                "index": "addToIndex" in args_by_name,
                "items": [],
            }
            if len(item_args) == 1 or text(item_args[2]) == "true":
                rows[name]["main_item"] = item
    for node in walk(root):
        if node.type != "method_invocation":
            continue
        name, target, args = invocation(node)
        if name != "add" or target is None:
            continue
        parent = next(method_calls(target, "addToTag"), None)
        if parent is not None:
            tag = text(invocation(parent)[2][0])
            if tag in rows:
                rows[tag]["items"].extend(item for arg in args for item in registry.items(arg))
    for row in rows.values():
        row["items"] = list(dict.fromkeys(row["items"]))
    return rows


UNKNOWN = object()

# `FluidStack`'s first argument: Create's own fluids and the vanilla ones the storyboards use, as (name, id). A flowing
# fluid is its source here: the scene shows the fluid, not its level.
FLUIDS = {"AllFluids.CHOCOLATE": ("chocolate", "create:chocolate"), "AllFluids.HONEY": ("honey", "create:honey"),
          "NeoForgeMod.MILK": ("milk", "neoforge:milk"), "Fluids.WATER": ("water", "minecraft:water"), "Fluids.LAVA": ("lava", "minecraft:lava"),
          "Fluids.FLOWING_LAVA": ("lava", "minecraft:lava")}


def fluid_of(source):
    """The fluid a `new FluidStack(...)` expression names."""
    if (milk := re.search(r"\bNeoForgeMod\.MILK\b", source)):
        return FLUIDS["NeoForgeMod.MILK"]
    match = re.search(r"\b(AllFluids|Fluids)\.([A-Z_]+)", source)
    if not match:
        return None
    key = f"{match[1]}.{match[2]}"
    if key not in FLUIDS and match[1] == "AllFluids":
        return match[2].lower(), f"create:{match[2].lower()}"
    return FLUIDS.get(key)


# The Fluid Tank blocks the fluid instructions can act on (`FluidTankBlockEntity`, `CreativeFluidTankBlockEntity`).
TANKS = {"create:fluid_tank", "create:creative_fluid_tank"}
# The other blocks a scene fills and drains through their fluid capability (`rules::ponder_fluid::Vessel`).
VESSELS = {"create:item_drain", "create:spout", "create:basin"}
# `BrassTunnelBlockEntity.SelectionMode`, in order: read from the source when the storyboards are generated.
SELECTION_MODES = ["SPLIT", "FORCED_SPLIT", "ROUND_ROBIN", "FORCED_ROUND_ROBIN", "PREFER_NEAREST", "RANDOMIZE", "SYNCHRONIZE"]


def selection_modes(create):
    """The mode names in the enum's order, `SELECTION_MODES` when the source does not have them."""
    path = create / "content/logistics/tunnel/BrassTunnelBlockEntity.java"
    if path.exists():
        match = re.search(r"enum SelectionMode[^{]*\{(.*?);", path.read_text(encoding="utf-8"), re.S)
        if match:
            return re.findall(r"^\s*([A-Z_]+)\(", match[1], re.M) or SELECTION_MODES
    return SELECTION_MODES


# The block a scene's crafter instructions act on (`MechanicalCrafterBlockEntity`).
CRAFTER = "create:mechanical_crafter"


class Links(list):
    """An `ArrayList` a storyboard fills with the links `showIndependentSection` returns."""


class Storyboard:
    def __init__(self, registry, method, helpers, dimensions, blocks=None):
        self.registry = registry
        # The block id at each position of the scene's structure.
        self.blocks = blocks or {}
        self.tick = 0
        self.env = {}
        self.ops = []
        self.unhandled = Counter()
        self.inert = Counter()
        self.next_section = 1
        self.next_caption = 1
        self.key = None
        self.helpers = helpers
        self.depth = 0
        self.dimensions = dimensions
        self.next_link = 1
        # The mobs `createEntity` made, by link.
        self.mobs = {}
        # `break`, `continue` or `return` in flight, and what the last `return` carried.
        self.flow = None
        self.returned = UNKNOWN
        self.breaking = {}
        # The Millstones a scene put an item in: the tick and the item, until it takes it out again.
        self.grinding = {}
        # The items a scene laid out on each Table Cloth.
        self.cloth_items = {}
        self.bounds = [0, 0, max(dimensions[0], dimensions[2])]
        self.scale = 1
        self.offset = 0
        self.execute(field(method, "body"))
        # A millstone nobody emptied grinds to the end.
        for key, (started, item) in self.grinding.items():
            self.ops.append([started, "grind", [list(key)], max(1, self.tick - started), item])

    def emit(self, op, *values):
        self.ops.append([self.tick, op, *values])

    def execute(self, node):
        if node is None:
            return
        if self.flow:
            return
        if node.type in {"block", "constructor_body"}:
            for child in node.named_children:
                self.execute(child)
                if self.flow:
                    break
        elif node.type == "local_variable_declaration":
            for child in node.named_children:
                if child.type == "variable_declarator":
                    self.env[text(field(child, "name"))] = self.value(field(child, "value"))
        elif node.type == "expression_statement":
            self.value(node.named_children[0])
        elif node.type == "if_statement":
            condition = self.value(field(node, "condition"))
            if condition is not UNKNOWN:
                self.execute(field(node, "consequence" if condition else "alternative"))
            else:
                self.unhandled["if"] += 1
        elif node.type == "for_statement":
            init, condition = field(node, "init"), field(node, "condition")
            self.execute(init)
            for _ in range(64):
                check = self.value(condition)
                if check is UNKNOWN:
                    self.unhandled["for"] += 1
                    break
                if not check:
                    break
                self.execute(field(node, "body"))
                if self.flow == "break":
                    self.flow = None
                    break
                if self.flow == "return":
                    break
                self.flow = None
                self.value(field(node, "update"))
        elif node.type == "enhanced_for_statement":
            values = self.value(field(node, "value"))
            if isinstance(values, list):
                name = text(field(node, "name"))
                before = self.env.get(name, UNKNOWN)
                for value in list(values):
                    self.env[name] = value
                    self.execute(field(node, "body"))
                    if self.flow == "break":
                        self.flow = None
                        break
                    if self.flow == "return":
                        break
                    self.flow = None
                self.env[name] = before
            else:
                self.unhandled[node.type] += 1
                if os.environ.get("PONDER_DEBUG"):
                    print("UNHANDLED for", self.key, text(node)[:400], file=sys.stderr)
        elif node.type in {"break_statement", "continue_statement"}:
            self.flow = node.type.split("_")[0]
        elif node.type == "return_statement":
            self.returned = self.value(node.named_children[0]) if node.named_children else UNKNOWN
            self.flow = "return"
        elif node.type not in {"line_comment", "block_comment"}:
            self.unhandled[node.type] += 1

    def value(self, node):
        if node is None:
            return UNKNOWN
        source, kind = text(node), node.type
        if kind == "identifier":
            if source not in self.env and len(source) > 1 and source.isupper():
                # A statically imported constant (`SHAPE`, `LEVEL`): named as its field is in a property position.
                return source.lower()
            return self.env.get(source, UNKNOWN)
        if kind == "parenthesized_expression":
            return self.value(node.named_children[0])
        # `new BlockPos[]{a, b}` and `a[i]`: a list of what the initializer holds.
        if kind in {"array_creation_expression", "array_initializer"}:
            initializer = node if kind == "array_initializer" else field(node, "value")
            if initializer is not None:
                return [self.value(child) for child in initializer.named_children]
        if kind == "array_access":
            array, index = self.value(field(node, "array")), self.value(field(node, "index"))
            if isinstance(array, list) and isinstance(index, int) and not isinstance(index, bool) and 0 <= index < len(array):
                return array[index]
            return UNKNOWN
        if kind == "string_literal":
            return java_string(node)
        if kind in {"true", "false"}:
            return kind == "true"
        if kind == "null_literal":
            return None
        if kind == "hex_integer_literal":
            return int(source.rstrip("lL"), 16)
        if kind in {"decimal_integer_literal", "decimal_floating_point_literal"}:
            return float(source.rstrip("fFdDlL")) if any(c in source for c in ".eEfFdD") else int(source.rstrip("lL"))
        if kind == "unary_expression":
            value = self.value(field(node, "operand"))
            if value is not UNKNOWN:
                return {"-": lambda: -value, "+": lambda: value, "!": lambda: not value}.get(
                    text(field(node, "operator")), lambda: UNKNOWN)()
        if kind == "binary_expression":
            left, right = (self.value(field(node, side)) for side in ("left", "right"))
            operator = text(field(node, "operator"))
            # `state.getValue(P) - 1`: the old value's offset, worked out where the old state is known.
            if isinstance(left, tuple) and left[:1] == ("old",) and operator in {"+", "-"} \
                    and isinstance(right, int) and not isinstance(right, bool):
                return ("old", left[1], left[2] + (right if operator == "+" else -right))
            if operator == "+" and UNKNOWN not in (left, right) and (isinstance(left, str) or isinstance(right, str)) \
                    and all(isinstance(v, (str, int, float)) and not isinstance(v, bool) for v in (left, right)):
                return java_text(left) + java_text(right)
            if UNKNOWN not in (left, right):
                operators = {
                    "+": lambda: left + right, "-": lambda: left - right,
                    "*": lambda: left * right, "/": lambda: int(left / right) if isinstance(left, int) and isinstance(right, int) else left / right,
                    "%": lambda: left % right, "<": lambda: left < right, "<=": lambda: left <= right,
                    ">": lambda: left > right, ">=": lambda: left >= right, "==": lambda: left == right,
                    "!=": lambda: left != right, "&&": lambda: left and right, "||": lambda: left or right,
                    "^": lambda: left ^ right if isinstance(left, bool) and isinstance(right, bool) else UNKNOWN,
                }
                try:
                    return operators.get(operator, lambda: UNKNOWN)()
                except (TypeError, ZeroDivisionError):
                    return UNKNOWN
        if kind == "ternary_expression":
            condition = self.value(field(node, "condition"))
            if condition is not UNKNOWN:
                return self.value(field(node, "consequence" if condition else "alternative"))
        if kind == "cast_expression":
            return self.value(field(node, "value"))
        if kind == "update_expression":
            name = text(node.named_children[0])
            if name in self.env and isinstance(self.env[name], (int, float)):
                before = self.env[name]
                self.env[name] += -1 if "--" in source else 1
                # `i++` is the old value, `++i` the new one.
                return before if source.startswith(name) else self.env[name]
        if kind == "assignment_expression":
            name = text(field(node, "left"))
            value = self.value(field(node, "right"))
            if text(field(node, "operator")) == "=":
                self.env[name] = value
            return value
        if kind == "field_access":
            if source == "CommonComponents.EMPTY":
                return ("text", "")
            if ids := self.registry.items(node):
                return ("id", ids[0], {})
            prefix, _, field_name = source.rpartition(".")
            if prefix.split(".")[-1] in {"Direction", "Axis", "Vec3", "BlockPos"}:
                if field_name == "ZERO":
                    return (0, 0, 0)
                return field_name.lower()
            if source == "Iterate.horizontalDirections":
                return ["north", "east", "south", "west"]
            if source == "Iterate.trueAndFalse":
                return [True, False]
            # `array.length`.
            if field_name == "length" and isinstance(counted := self.value(field(node, "object")), list):
                return len(counted)
            if source == "Iterate.directions":
                return list(DIRECTIONS)
            if field_name.isupper():
                return field_name.lower()
        if kind == "object_creation_expression":
            args = [self.value(a) for a in field(node, "arguments").named_children]
            name = text(field(node, "type"))
            if name == "CreateSceneBuilder":
                return ("scene",)
            # The chain conveyor scene's own `ParrotElementImpl` (it hangs the parrot below the chain with a wrench): drawn as
            # a plain parrot; `scene.addInstruction(new CreateParrotInstruction(.., element))` is what adds it.
            if name == "ChainConveyorParrotElement" and len(args) == 2 and numbers(args[0], 3):
                pose = re.search(r"(\w+Pose)::new", text(field(node, "arguments")))
                if pose and pose[1] in POSES:
                    return ("element", [float(v) for v in args[0]], POSES[pose[1]])
            if name.startswith(("ArrayList", "LinkedList")):
                return Links()
            # `new FactoryPanelPosition(pos, slot)`: `.pos()` and `.slot()` read it back.
            if name == "FactoryPanelPosition" and len(args) == 2:
                return ("panel", args[0], args[1])
            if name in {"Vec3", "Vec3i", "BlockPos"} and numbers(args, 3):
                return tuple(args)
            if name in {"ItemParticleOption", "BlockParticleOption"}:
                return "item"
            if name == "FluidStack" and (fluid := fluid_of(text(node))):
                # (`fluid`, short name, amount in mB, id): the name is what the particle code reads.
                amount = args[1] if len(args) > 1 and isinstance(args[1], int) and not isinstance(args[1], bool) else 0
                return ("fluid", fluid[0], amount, fluid[1])
            if name == "ItemStack" and args and isinstance(args[0], tuple) and args[0][0] == "id":
                # `new ItemStack(item, count)`: the count is a fourth element, which a stack without one leaves out.
                if len(args) == 2 and isinstance(args[1], int) and not isinstance(args[1], bool) and args[1] != 1:
                    return (*args[0][:3], args[1])
                return args[0]
            if name == "AABB":
                if numbers(args, 6):
                    return ("aabb", tuple(args[:3]), tuple(args[3:]))
                if len(args) in {1, 2} and all(isinstance(v, tuple) and numbers(v, 3) for v in args):
                    end = args[1] if len(args) == 2 else tuple(v + 1 for v in args[0])
                    return ("aabb", tuple(map(min, args[0], end)), tuple(map(max, args[0], end)))
            return UNKNOWN
        if kind == "method_invocation":
            return self.call(*invocation(node))
        return UNKNOWN

    def call(self, name, target, args):
        target_text = text(target)
        value = self.value(target)
        values = [self.value(node) for node in args]
        # `FluidPipeBlock.PROPERTY_BY_DIRECTION.values()`: the six side properties, named as the directions are.
        if target_text.endswith("FluidPipeBlock.PROPERTY_BY_DIRECTION") and name == "values" and not args:
            return list(DIRECTIONS)
        if target_text == "scene" or value == ("scene",):
            if name in {"world", "overlay", "special", "effects"}:
                return ("service", name)
            if name == "title" and values and isinstance(values[0], str):
                self.key = values[0]
            elif name == "idle" and numbers(values, 1):
                self.tick += max(0, int(values[0]))
            # `addInstruction(new CreateParrotInstruction(ticks, direction, element))` adds the element; the lambda
            # `s -> s.linkElement(element, link)` names it (`ElementLinkImpl`, a variable the storyboard declared).
            elif name == "addInstruction" and len(args) == 1 and (
                    made := re.fullmatch(r"newCreateParrotInstruction\(\d+,Direction\.\w+,(\w+)\)", re.sub(r"\s+", "", text(args[0])))) \
                    and isinstance(self.env.get(made[1]), tuple) and self.env[made[1]][:1] == ("element",):
                new = self.next_link
                self.next_link += 1
                self.emit("birb", new, self.env[made[1]][1], self.env[made[1]][2])
                self.env[made[1]] = ("link", new)
            elif name == "addInstruction" and len(args) == 1 and (
                    linked := re.fullmatch(r"\w+->\w+\.linkElement\((\w+),(\w+)\)", re.sub(r"\s+", "", text(args[0])))) \
                    and isinstance(self.env.get(linked[1]), tuple) and self.env[linked[1]][:1] == ("link",):
                self.env[linked[2]] = self.env[linked[1]]
            elif name in {"addKeyframe", "addLazyKeyframe"}:
                self.emit("marker")
            elif name == "configureBasePlate" and numbers(values, 3):
                self.bounds = values
            elif name == "scaleSceneView" and numbers(values, 1):
                self.scale = values[0]
            elif name == "setSceneOffsetY" and numbers(values, 1):
                self.offset = values[0]
            elif name == "rotateCameraY" and numbers(values, 1):
                self.emit("yaw", values[0])
            elif name == "showBasePlate":
                x, z, size = self.bounds
                self.emit("show", 0, box((x, 0, z), (x + size - 1, 0, z + size - 1)), DIRECTIONS["up"])
            elif name in {"removeShadow", "debug"}:
                # The ground shadow under a scene's sections is not drawn here, and `debug` only logs to the developer's console.
                self.inert[f"scene.{name}"] += 1
            elif name not in {"world", "overlay", "special", "effects", "title", "markAsFinished", "setNextUpEnabled", "getCurrentTime"}:
                self.unhandled[f"scene.{name}"] += 1
            return UNKNOWN

        # `Component.literal(text)`, its `getString()` and `Component.Serializer.toJson(component, ...)`.
        if target_text == "Component" and name == "literal" and len(values) == 1 and isinstance(values[0], str):
            return ("text", values[0])
        if isinstance(value, tuple) and value[:1] == ("text",) and name == "getString" and not values:
            return value[1]
        if target_text == "Component.Serializer" and name == "toJson" and values \
                and isinstance(values[0], tuple) and values[0][:1] == ("text",):
            return ("json", values[0][1])
        # `FluidHelper.copyStackWithAmount(stack, amount)`.
        if target_text == "FluidHelper" and name == "copyStackWithAmount" and len(values) == 2 \
                and isinstance(values[0], tuple) and values[0][:1] == ("fluid",) and isinstance(values[1], int):
            return ("fluid", values[0][1], values[1], values[0][3])

        # The boxes `chaseBoundingBoxOutline` outlines: shapes the storyboard asks for by name and what `AABB` does to one.
        if name == "bounds" and not values:
            # `AllShapes.CASING_13PX.get(direction).bounds()`: the casing 13 pixels tall.
            if target_text.startswith("AllShapes.CASING_13PX.get("):
                return ("aabb", (0, 0, 0), (1, 13 / 16, 1))
            # A Shaft's shape (`SIX_VOXEL_POLE`): six pixels across the middle, the length of the block.
            if "AllBlocks.SHAFT.getDefaultState()" in target_text and (axis := re.search(r"ShaftBlock\.AXIS, ?Axis\.([XYZ])", target_text)):
                low, high = [0.375] * 3, [0.625] * 3
                low["xyz".index(axis[1].lower())], high["xyz".index(axis[1].lower())] = 0, 1
                return ("aabb", tuple(low), tuple(high))
        if isinstance(value, tuple) and value[:1] == ("aabb",) and name in AABB_METHODS:
            return aabb_method(value, name, values)
        # Text a board shows: `Component.literal`, `CreateLang.translateDirect(key)`, `stack.getHoverName()` and `append`
        # make a list of parts the player words from the language: `["lit", text]`, `["lang", key]`, `["name", item]`.
        if target_text == "CreateLang" and name == "translateDirect" and len(values) == 1 and isinstance(values[0], str):
            return ("lang", "create." + values[0])
        if isinstance(value, tuple) and value[:1] == ("id",) and name in {"getHoverName", "asStack"} and not values:
            return ("name", value[1]) if name == "getHoverName" else value
        if isinstance(value, tuple) and value[:1] in {("text",), ("lang",), ("name",), ("parts",)} and name == "append" \
                and len(values) == 1 and isinstance(values[0], tuple) and values[0][:1] in {("text",), ("lang",), ("name",), ("parts",)}:
            return ("parts", text_parts(value) + text_parts(values[0]))

        # `stack.copy()` is the stack; `stack.copyWithCount(n)` is the stack of `n`.
        if isinstance(value, tuple) and value[:1] == ("id",) and name in {"copy", "copyWithCount"}:
            if name == "copy" and not values:
                return value
            if name == "copyWithCount" and len(values) == 1 and isinstance(values[0], int) and not isinstance(values[0], bool):
                return (*value[:3], values[0])

        # `PackageItem.containing(...)` picks a random style (`PackageStyles.getRandomBox`): the first one stands for it.
        if target_text == "PackageItem" and name == "containing":
            return ("id", "create:cardboard_package_12x12", {})
        # `PackageStyles.getDefaultBox()` is the first style's box (`ALL_BOXES.get(0)`), the cardboard 12x12 one.
        if target_text == "PackageStyles" and name == "getDefaultBox" and not values:
            return ("id", "create:cardboard_package_12x12", {})
        # `AllFluids.CHOCOLATE.get().getFluidType().getBucket(stack)`: the fluid's bucket item (`create:<fluid>_bucket`).
        if name == "getBucket" and (bucket := re.match(r"AllFluids\.([A-Z_]+)\.get\(\)\s*\.getFluidType\(\)$", target_text)):
            return ("id", f"create:{bucket[1].lower()}_bucket", {})
        # What `VecHelper`, `Vec3`, `Couple`, `List` and `Collections` do to the values a storyboard builds.
        if target_text == "VecHelper" and name == "getCenterOf" and len(values) == 1 and numbers(values[0], 3):
            return tuple(v + 0.5 for v in values[0])
        if target_text == "Vec3" and name == "atLowerCornerOf" and len(values) == 1 and numbers(values[0], 3):
            return tuple(values[0])
        if target_text == "Couple" and name == "create" and len(values) == 2:
            return ("couple", values[0], values[1])
        if isinstance(value, tuple) and value[:1] == ("couple",) and name in {"getFirst", "getSecond"} and not values:
            return value[1 if name == "getFirst" else 2]
        if isinstance(value, tuple) and value[:1] == ("panel",) and name in {"pos", "slot"} and not values:
            return value[1 if name == "pos" else 2]
        if target_text in {"List", "ImmutableList"} and name == "of":
            return list(values)
        if target_text == "Collections" and name == "reverse" and len(values) == 1 and isinstance(values[0], list):
            values[0].reverse()
            return UNKNOWN
        # A `Direction`, as the lowercase name this script keeps: `getAxis`, `getOpposite`, `getClockWise`, `getNormal`.
        if isinstance(value, str) and value in DIRECTIONS and not values:
            vertical = value in {"up", "down"}
            ring = ["north", "east", "south", "west"]
            if name == "getAxis":
                return next(axis for axis, step in zip("xyz", DIRECTIONS[value]) if step)
            if name == "getOpposite":
                return next(side for side, step in DIRECTIONS.items() if step == tuple(-v for v in DIRECTIONS[value]))
            if name in {"getClockWise", "getCounterClockWise"} and not vertical:
                return ring[(ring.index(value) + (1 if name == "getClockWise" else -1)) % 4]
            if name == "getNormal":
                return DIRECTIONS[value]

        # `FluidFX.getFluidParticle(stack)`: Create's `FluidStackParticle`. `VecHelper.offsetRandomly(vec, random, radius)`
        # is `vec` plus up to `radius` either way on each axis: the player draws it, so only the radius is kept.
        if target_text == "FluidFX" and name == "getFluidParticle" and values and isinstance(values[0], tuple) and values[0][0] == "fluid":
            return ("particle", values[0][1])
        if target_text == "VecHelper" and name == "offsetRandomly" and len(values) == 3 and numbers(values[2:], 1):
            return ("jitter", values[2])

        if target_text == "util" and name in {"select", "grid", "vector"}:
            return ("service", name)

        if target is None and name in PANEL_HELPERS and len(values) >= 3 and numbers(values[1], 3):
            verb, constant = PANEL_HELPERS[name]
            given = values[3:] if constant is None else [constant]
            if verb == "item":
                given = [given[0][1] if isinstance(given[0], tuple) else ""]
            # `join` and `bend` name the other panel by its position and slot.
            given = [PANEL_SLOTS.index(v) if v in PANEL_SLOTS else v for v in given]
            self.emit("panel", verb, list(values[1]), PANEL_SLOTS.index(values[2]), *given)
            return UNKNOWN
        if target is None and name in self.helpers and self.depth < 8:
            method = self.helpers[name]
            params = field(method, "parameters").named_children
            if len(params) == len(values):
                previous = self.env
                self.env = {text(field(param, "name")): v for param, v in zip(params, values)}
                self.depth += 1
                self.returned = UNKNOWN
                self.execute(field(method, "body"))
                self.depth -= 1
                self.env = previous
                result, self.returned, self.flow = self.returned, UNKNOWN, None
                return result
            return UNKNOWN

        if isinstance(value, tuple) and value[0] == "service":
            owner = value[1]
            match owner:
                case "select":
                    return self.select(name, values)
                case "grid" | "vector":
                    return vector(name, values)
                case "world":
                    return self.world(name, values, args)
                case "overlay":
                    if name in {"showText", "showOutlineWithText"}:
                        duration = next((v for v in values if isinstance(v, int)), None)
                        if duration is not None:
                            if name == "showOutlineWithText" and isinstance(values[0], list) and values[0]:
                                self.emit("outline", *selection_bounds(values[0]), "white", duration)
                            return ("caption", duration, {})
                    if name in {"showOutline", "chaseBoundingBoxOutline", "showLine", "showBigLine"} and len(values) == 4 and isinstance(values[3], int):
                        color, first, second, duration = values
                        color = color if isinstance(color, str) else "white"
                        if name == "showOutline" and isinstance(second, list) and second:
                            self.emit("outline", *selection_bounds(second), color, duration)
                            return UNKNOWN
                        if name == "chaseBoundingBoxOutline" and isinstance(second, tuple) and second[0] == "aabb":
                            self.emit("outline", *second[1:], color, duration)
                            return UNKNOWN
                        if name in {"showLine", "showBigLine"} and isinstance(first, tuple) and isinstance(second, tuple) and numbers(first, 3) and numbers(second, 3):
                            self.emit("line", first, second, color, duration)
                            return UNKNOWN
                    # `showFilterSlotInput`, `showScrollInput` and friends: `HighlightValueBoxInstruction`, a white
                    # outline box of the given size for the duration.
                    if name in HIGHLIGHTS and (box_ := highlight_box(name, values)):
                        self.emit("outline", *box_, "white", values[-1])
                        return UNKNOWN
                    if name == "showControls" and len(values) == 3 and isinstance(values[0], tuple):
                        self.emit("control", values[0], values[2] if isinstance(values[2], int) else 40)
                    else:
                        self.unhandled[f"overlay.{name}"] += 1
                case "effects":
                    # `CreateSceneBuilder.EffectInstructions.superGlue` -> `SuperGlueItem.spawnParticles`.
                    if name == "superGlue" and len(values) == 3 and numbers(values[0], 3) and isinstance(values[1], str)                             and values[1] in DIRECTIONS and isinstance(values[2], bool):
                        self.emit("glue", list(values[0]), list(DIRECTIONS[values[1]]), values[2])
                        return UNKNOWN
                    # `PonderEffectInstructions.simpleParticleEmitter` / `particleEmitterWithinBlockSpace`.
                    particle = values[0][1] if values and isinstance(values[0], tuple) and values[0][0] == "particle" else None
                    if name in {"simpleParticleEmitter", "particleEmitterWithinBlockSpace"} and values                             and (isinstance(values[0], str) or particle):
                        motion = values[1] if len(values) > 1 and isinstance(values[1], tuple) and numbers(values[1], 3) else (0, 0, 0)
                        jitter = values[1][1] if len(values) > 1 and isinstance(values[1], tuple) and values[1][0] == "jitter" else 0
                        return ("emitter", values[0] if isinstance(values[0], str) else particle, motion,
                                name == "particleEmitterWithinBlockSpace", jitter)
                    # `emitParticles(location, emitter, amountPerCycle, cycles)`.
                    if name == "emitParticles" and len(values) == 4 and numbers(values[0], 3)                             and isinstance(values[1], tuple) and values[1][0] == "emitter" and numbers(values[2:], 2):
                        self.emit("particles", values[1][1], list(values[0]), list(values[1][2]), values[1][3],
                                  values[2], values[3], *([values[1][4]] if values[1][4] else []))
                        return UNKNOWN
                    if name == "createRedstoneParticles" and len(values) == 3 and numbers(values[0], 3) and numbers(values[1:], 2):
                        self.emit("particles", "redstone", [v + 0.5 for v in values[0]], [0, 0, 0], True, values[2], 1)
                        return UNKNOWN
                    if name in {"indicateSuccess", "indicateRedstone", "rotationDirectionIndicator", "rotationSpeedIndicator"} and values:
                        if isinstance(values[0], tuple) and numbers(values[0], 3):
                            point = tuple(v + 0.5 for v in values[0])
                            self.emit("control", point, 15)
                            return UNKNOWN
                    self.unhandled[f"effects.{name}"] += 1
                case "special":
                    return self.special(name, values, args)
            return UNKNOWN

        if isinstance(value, tuple) and value:
            if value[0] == "aabb":
                lo, hi = value[1:]
                if name in {"inflate", "deflate"} and (numbers(values, 1) or numbers(values, 3)):
                    sign = 1 if name == "inflate" else -1
                    sizes = [sign * v for v in (values * 3 if len(values) == 1 else values)]
                    return ("aabb", tuple(x - d for x, d in zip(lo, sizes)), tuple(x + d for x, d in zip(hi, sizes)))
                if name == "move" and len(values) == 1 and isinstance(values[0], tuple):
                    values = values[0]
                if numbers(values, 3):
                    if name == "move":
                        return ("aabb", tuple(a + b for a, b in zip(lo, values)), tuple(a + b for a, b in zip(hi, values)))
                    if name == "expandTowards":
                        return ("aabb", tuple(a + min(b, 0) for a, b in zip(lo, values)), tuple(a + max(b, 0) for a, b in zip(hi, values)))
                    if name == "contract":
                        return ("aabb", tuple(a - min(b, 0) for a, b in zip(lo, values)), tuple(a - max(b, 0) for a, b in zip(hi, values)))
                return UNKNOWN
            if value[0] == "caption":
                options = value[2]
                if name == "text":
                    key = f"text_{self.next_caption}"
                    self.next_caption += 1
                    self.emit("caption", key, value[1], options,
                              values[0] if values and isinstance(values[0], str) else None)
                elif name == "attachKeyFrame":
                    self.emit("marker")
                elif name == "pointAt" and len(values) == 1 and isinstance(values[0], tuple) and numbers(values[0], 3):
                    options["target"] = values[0]
                elif name == "placeNearTarget":
                    options["near"] = True
                elif name == "independent" and numbers(values, 1):
                    options["y"] = values[0]
                elif name == "colored" and len(values) == 1 and isinstance(values[0], str):
                    options["color"] = values[0]
                return value
            # `state.getValue(P).getOpposite()`.
            if value[0] == "old" and name == "getOpposite" and not values and value[2] == 0:
                return ("opposite", value[1])
            if value[0] == "id":
                # `AllBlocks.NIXIE_TUBES.get(DyeColor.BLUE)`.
                if name == "get" and len(values) == 1 and values[0] in COLORS and (dyed := DYED.get(target_text.split(".")[-1])):
                    return ("id", f"create:{values[0]}_{dyed}", value[2])
                if name in {"getDefaultState", "defaultBlockState", "get", "asStack", "asItem", "copy", "copyWithCount"}:
                    return value
                # `FluidPipeBlock.getAxisState(axis)`: open on both sides along the axis and shut on the others.
                if name == "getAxisState" and len(values) == 1 and values[0] in {"x", "y", "z"}:
                    axes = {"east": "x", "west": "x", "up": "y", "down": "y", "north": "z", "south": "z"}
                    return ("id", value[1], value[2] | {side: str(axis == values[0]).lower() for side, axis in axes.items()})
                # The state a `modifyBlock` lambda gets is the old one: `getValue` reads its property.
                if name == "getValue" and value[1] == "" and len(values) == 1 and isinstance(values[0], str):
                    return ("old", values[0], 0)
                # `setValue(P, old value, with an offset or turned round)`: worked out per block when the scene is built.
                if name == "setValue" and len(values) == 2 and isinstance(values[0], str) \
                        and isinstance(values[1], tuple) and values[1][:1] in {("old",), ("opposite",)}:
                    spec = {"from": values[1][1]}
                    if values[1][0] == "opposite":
                        spec["opposite"] = True
                    elif values[1][2]:
                        spec["add"] = values[1][2]
                    return ("id", value[1], value[2] | {values[0]: spec})
                if name == "setValue" and len(values) == 2 and all(isinstance(v, (str, bool, int)) for v in values):
                    return ("id", value[1], value[2] | {str(values[0]): str(values[1]).lower()})
                if name == "cycle" and len(values) == 1 and isinstance(values[0], str):
                    return ("id", value[1], value[2] | {values[0]: None})
            return vector(name, [value, *values])
        if isinstance(value, list) and not isinstance(value, Links) and name == "copy" and not values:
            return list(value)
        if isinstance(value, Links):
            if name == "add" and len(values) == 1:
                value.append(values[0])
            elif name == "get" and len(values) == 1 and isinstance(values[0], int) and 0 <= values[0] < len(value):
                return value[values[0]]
            elif name == "size":
                return len(value)
            return UNKNOWN
        if isinstance(value, list) and values and isinstance(values[0], list):
            if name == "add":
                return value + values[0]
            if name in {"substract", "subtract"}:
                return [p for p in value if p not in values[0]]
            if name == "intersect":
                return [p for p in value if p in values[0]]
        return UNKNOWN

    def special(self, name, values, args):
        """`CreateSceneBuilder.SpecialInstructions`: parrots (the Ponder library's `ParrotElement`) and minecarts.

        Each is a timeline for the player (`rules::ponder_entities`): `birb`/`cart`/`mob` create an element and its link,
        `entity_move` and `entity_turn` are the linear `AnimateParrotInstruction`/`AnimateMinecartInstruction`, `poi` is
        `movePointOfInterest`, `entity_hide` is `FadeOutOfSceneInstruction`."""
        link = values[0] if values and isinstance(values[0], tuple) and values[0][:1] == ("link",) else None
        if name == "createBirb" and len(values) == 2 and numbers(values[0], 3) and len(args) == 2:
            pose = POSES.get((re.search(r"(\w+Pose)::new", text(args[1])) or [None, None])[1])
            if pose:
                new = self.next_link
                self.next_link += 1
                self.emit("birb", new, [float(v) for v in values[0]], pose)
                return ("link", new)
        if name == "changeBirbPose" and link and len(args) == 2:
            pose = POSES.get((re.search(r"(\w+Pose)::new", text(args[1])) or [None, None])[1])
            if pose:
                self.emit("birb_pose", link[1], pose)
                return UNKNOWN
        if name in {"moveParrot", "moveCart"} and link and len(values) == 3 and numbers(values[1], 3) \
                and isinstance(values[2], (int, float)):
            self.emit("entity_move", link[1], [float(v) for v in values[1]], int(values[2]))
            return UNKNOWN
        if name == "rotateParrot" and link and numbers(values[1:], 4):
            self.emit("entity_turn", link[1], [float(v) for v in values[1:4]], int(values[4]))
            return UNKNOWN
        # `MinecartElement.setRotation` takes the yaw alone.
        if name == "rotateCart" and link and numbers(values[1:], 2):
            self.emit("entity_turn", link[1], [0.0, float(values[1]), 0.0], int(values[2]))
            return UNKNOWN
        # `movePointOfInterest(BlockPos)` aims at the block's centre; the `Vec3` overload at the point.
        if name == "movePointOfInterest" and len(values) == 1 and numbers(values[0], 3):
            point = [v + 0.5 for v in values[0]] if all(isinstance(v, int) for v in values[0]) else list(values[0])
            self.emit("poi", [float(v) for v in point])
            return UNKNOWN
        if name == "conductorBirb" and link and len(values) == 2 and isinstance(values[1], bool):
            self.emit("birb_conductor", link[1], values[1])
            return UNKNOWN
        if name == "hideElement" and link and len(values) == 2 and (values[1] is None or isinstance(values[1], str)):
            self.emit("entity_hide", link[1], list(DIRECTIONS[values[1]]) if values[1] in DIRECTIONS else None)
            return UNKNOWN
        if name == "createCart" and len(values) == 3 and numbers(values[0], 3) and isinstance(values[1], (int, float)) \
                and len(args) == 3:
            kind = CARTS.get((re.search(r"(\w+)::new", text(args[2])) or [None, None])[1])
            if kind:
                new = self.next_link
                self.next_link += 1
                self.emit("cart", new, [float(v) for v in values[0]], float(values[1]), kind)
                return ("link", new)
        self.unhandled[f"special.{name}"] += 1
        return UNKNOWN

    def create_mob(self, node):
        """`createEntity(w -> { Sheep entity = EntityType.SHEEP.create(w); ... return entity; })`: the type, where it
        stands (`setPos`/`setPosRaw` of a `Vec3` the lambda made), the yaw it is turned to and the dye of a sheep."""
        _, body = self.lambda_body(node)
        source = text(body)
        kind = re.search(r"EntityType\.([A-Z_]+)\.create", source)
        pos = re.search(r"setPos(?:Raw)?\(\s*(\w+)\.x\s*,", source)
        if body is None or not kind or not pos or kind[1].lower() not in MOBS:
            return None
        point = UNKNOWN
        for declaration in walk(body):
            if declaration.type == "local_variable_declaration":
                for child in declaration.named_children:
                    if child.type == "variable_declarator" and text(field(child, "name")) == pos[1]:
                        point = self.value(field(child, "value"))
        if not numbers(point, 3):
            return None
        yaws = re.findall(r"setYRot\((?:\w+\.yRotO\s*=\s*)?(-?[\d.]+)\)", source)
        data = {}
        color = re.search(r"setColor\(DyeColor\.([A-Z_]+)\)", source)
        if color:
            data["Color"] = ["y", COLORS.index(color[1].lower())]
        return f"minecraft:{kind[1].lower()}", [float(v) for v in point], float(yaws[-1]) if yaws else 0.0, data

    def lambda_body(self, node):
        """The lambda's first parameter name and its body."""
        parameters = field(node, "parameters")
        if parameters is None:
            return None, None
        if parameters.type != "identifier":
            parameters = parameters.named_children[0] if parameters.named_children else None
            if parameters is not None and parameters.type == "formal_parameter":
                parameters = field(parameters, "name")
        return (text(parameters) if parameters is not None else None), field(node, "body")

    def nbt_entries(self, node):
        """`{key: [type, value]}` for the `put*` calls in an `nbt -> ...` lambda, or None when one is not understood."""
        param, body = self.lambda_body(node)
        if param is None or body is None:
            return None
        entries = {}
        # Locals the lambda declares (`Component component = Component.literal("0F");`) are known to the puts below.
        declared = {}
        if body.type == "block":
            for statement in body.named_children:
                if statement.type == "local_variable_declaration":
                    declared.update((text(field(d, "name")), self.env.get(text(field(d, "name")), UNKNOWN))
                                    for d in statement.named_children if d.type == "variable_declarator")
                    self.execute(statement)
        try:
            return self.nbt_puts(body, param, entries)
        finally:
            for name, before in declared.items():
                self.env[name] = before

    def nbt_puts(self, body, param, entries):
        for call in method_calls_all(body):
            name, target, args = invocation(call)
            owner = text(target)
            if owner == param and name in NBT_TYPES and len(args) == 2:
                value = self.value(args[1])
                # `Component.Serializer.toJson(..)`: this port saves a tube's text as the plain string.
                if isinstance(value, tuple) and value[:1] == ("json",):
                    value = value[1]
                kind = NBT_TYPES[name]
                key = java_string(args[0])
                if kind == "b" and isinstance(value, bool):
                    entries[key] = ["b", value]
                elif kind in ("i", "f") and isinstance(value, (int, float)) and not isinstance(value, bool):
                    entries[key] = [kind, int(value) if kind == "i" else float(value)]
                elif kind == "s" and isinstance(value, str):
                    entries[key] = ["s", value]
                else:
                    return None
            elif owner == "NBTHelper" and name == "writeEnum" and len(args) == 3 and text(args[0]) == param:
                entries[java_string(args[1])] = ["s", text(args[2]).split(".")[-1]]
            # `put("HeldItem", new TransportedItemStack(stack).serializeNBT(..))`: a Depot holding the stack.
            elif owner == param and name == "put" and len(args) == 2 and java_string(args[0]) == "HeldItem" \
                    and text(args[1]).startswith("new TransportedItemStack("):
                made = field(args[1], "object")
                stack = self.value(field(made, "arguments").named_children[0]) if made is not None else UNKNOWN
                if not (isinstance(stack, tuple) and stack[0] == "id"):
                    return None
                entries["HeldItem"] = ["held", stack[1]]
            # `put("VisualizedItems", NBTHelper.writeCompoundList(List.of(IntAttached.with(n, stack)), ..))`: the stacks a
            # Basin is giving out (`BasinBlockEntity.visualizedOutputItems`).
            elif owner == param and name == "put" and len(args) == 2 and java_string(args[0]) == "VisualizedItems":
                stacks = []
                for attached in method_calls_all(args[1]):
                    attached_name, attached_target, attached_args = invocation(attached)
                    if text(attached_target) == "IntAttached" and attached_name == "with" and len(attached_args) == 2:
                        stack = self.value(attached_args[1])
                        if not (isinstance(stack, tuple) and stack[0] == "id"):
                            return None
                        stacks.append(stack[1])
                if not stacks:
                    return None
                entries["VisualizedItems"] = ["items", stacks]
            elif owner == param and name == "put" and len(args) == 2 and args[1].type == "method_invocation" \
                    and text(field(args[1], "name")) == "saveOptional":
                holder = field(args[1], "object")
                stack = self.value(holder)
                if isinstance(stack, tuple) and stack[0] == "id":
                    entries[java_string(args[0])] = ["item", stack[1]]
                elif text(holder) == "ItemStack.EMPTY":
                    entries[java_string(args[0])] = ["item", ""]
                else:
                    return None
        if entries or not [c for c in walk(body) if c.type == "method_invocation"]:
            return entries
        return None

    def entity_entries(self, node):
        """Data for the `be -> ...` statements whose effect a renderer shows."""
        param, body = self.lambda_body(node)
        if body is not None and body.type == "block" and len(body.named_children) == 1:
            body = body.named_children[0]
            body = body.named_children[0] if body.type == "expression_statement" else body
        if param is not None and body is not None and body.type == "method_invocation":
            name, target, args = invocation(body)
            if text(target) == param and name == "setAnimatedSpeed" and len(args) == 1:
                value = self.value(args[0])
                if isinstance(value, (int, float)) and not isinstance(value, bool):
                    return {"CreatePonderAnimatedSpeed": ["f", float(value)]}
        # `be.forceFlag = raise` (`PostboxBlockEntity`: the flag is up while it holds a package or is forced) and
        # `ccte.disabled = true` (`ContraptionControlsBlockEntity.disabled`, saved as `Disabled`): a field a renderer reads.
        if param is not None and body is not None and body.type == "assignment_expression" \
                and text(field(body, "operator")) == "=":
            left = text(field(body, "left"))
            keys = {"forceFlag": "Filled", "disabled": "Disabled"}
            value = self.value(field(body, "right"))
            if left.startswith(param + ".") and left[len(param) + 1:] in keys and isinstance(value, bool):
                return {keys[left[len(param) + 1:]]: ["b", value]}
        return None

    def scripted_entity(self, node, positions):
        """Emits the rows for a `be -> ...` lambda on a block entity whose renderer reads a key Create saves.

        - `applyMaterialIfValid(planks)` on a Water Wheel: `Material`, the plank block the wheel is drawn in.
        - `inputInv.setStackInSlot(0, stack)` on a Millstone: it grinds (item particles) until the slot is emptied.
        - `activateDeferred()` on an Ejector: its lid is thrown open from now.
        - `ifh.fill(stack, EXECUTE)` through the capability of a Hose Pulley: its internal tank (`Tank`).
        """
        param, body = self.lambda_body(node)
        source = re.sub(r"\s+", " ", text(node))
        if (match := re.search(r"applyMaterialIfValid\( ?(\w+) ?\)", source)) and (
                stack := self.env.get(match[1])) and isinstance(stack, tuple) and stack[:1] == ("id",):
            self.emit("nbt", positions, {"Material": ["s", stack[1]]})
            return True
        if (match := re.search(r"inputInv\.setStackInSlot\( ?0, ?([\w.]+) ?\)", source)):
            empty = match[1] == "ItemStack.EMPTY"
            stack = self.env.get(match[1])
            if empty or (isinstance(stack, tuple) and stack[:1] == ("id",)):
                for pos in positions:
                    key = tuple(int(v) for v in pos)
                    started = self.grinding.pop(key, None)
                    if started is not None:
                        self.ops.append([started[0], "grind", [list(key)], self.tick - started[0], started[1]])
                    if not empty:
                        self.grinding[key] = (self.tick, stack[1])
                return True
        # A Table Cloth: `manuallyAddedItems.add(stack)` lays an item out (`Items`); a shop is `requestData` with an order of one
        # stack, a price tag and the way it faces (`RequestData`, `PriceItem`, `PriceCount`, `Facing`: `get2DDataValue`).
        if "manuallyAddedItems.add(" in source and (match := re.search(r"manuallyAddedItems\.add\( ?(\w+) ?\)", source)) \
                and isinstance(stack := self.env.get(match[1]), tuple) and stack[:1] == ("id",):
            for pos in positions:
                key = tuple(int(v) for v in pos)
                self.cloth_items.setdefault(key, []).append(stack[1])
            shown = self.cloth_items[tuple(int(v) for v in positions[0])]
            self.emit("nbt", positions, {"Items": ["items", list(shown)]})
            return True
        if "requestData = " in source and (match := re.search(r"new BigItemStack\( ?(\w+) ?\)", source)) \
                and isinstance(stack := self.env.get(match[1]), tuple) and stack[:1] == ("id",):
            entries = {"RequestData": ["request", stack[1]]}
            if facing := re.search(r"\.facing = Direction\.(\w+)", source):
                entries["Facing"] = ["i", {"south": 0, "west": 1, "north": 2, "east": 3}.get(facing[1].lower(), 0)]
            if price := re.search(r"priceTag\.setFilter\(new ItemStack\(Items\.(\w+)\)\)", source):
                entries["PriceItem"] = ["item", f"minecraft:{price[1].lower()}"]
            if count := re.search(r"priceTag\.count = (\d+)", source):
                entries["PriceCount"] = ["i", int(count[1])]
            self.emit("nbt", positions, entries)
            return True
        if re.fullmatch(r"\w+ ?-> ?\w+\.activateDeferred\(\) ?", source.strip()):
            self.emit("nbt", positions, {"Launch": ["b", True]})
            return True
        if "getCapability(Capabilities.FluidHandler.BLOCK" in source \
                and all(self.blocks.get(tuple(int(v) for v in pos)) == "create:hose_pulley" for pos in positions) and (fluid := self.fluid_op(node)) and fluid[0] == "fill":
            self.emit("nbt", positions, {"Tank": ["tank", [fluid[1], fluid[2]]]})
            return True
        return False

    def crafter_rows(self, node, positions):
        """Emits the `crafter` row for a `be -> ...` lambda that acts on the Mechanical Crafters at `positions`.

        `getInventory().insertItem(0, stack, false)` puts one item in a crafter's slot (the slot holds one);
        `getInventory().setItem(0, stack)` sets it; `insertItemStacked(handler, stack, false)` through the item handler
        of a crafter spreads the stack over its joined crafters; `checkCompletedRecipe(true)` and `ejectWholeGrid()` are
        the calls themselves. All of them need the blocks to be crafters, as the structure has them.
        """
        if not all(self.blocks.get(tuple(int(v) for v in pos)) == CRAFTER for pos in positions):
            return False
        body = re.sub(r"\s+", " ", text(node))
        stacked = lambda name: self.env.get(name) if isinstance(self.env.get(name), tuple) and self.env[name][:1] == ("id",) else None
        for pattern, kind in ((r"getInventory\(\) ?\.insertItem\( ?0, ?(\w+)(?:\.copy\(\))?, ?false ?\)", "insert"),
                              (r"getInventory\(\) ?\.setItem\( ?0, ?(\w+) ?\)", "set"),
                              (r"insertItemStacked\( ?\w+, ?(\w+), ?false ?\)", "stack")):
            if (match := re.search(pattern, body)) and (stack := stacked(match[1])):
                self.emit("crafter", kind, [list(pos) for pos in positions], stack[1], stack[3] if len(stack) > 3 else 1)
                return True
        for call, kind in (("checkCompletedRecipe(true)", "check"), ("ejectWholeGrid()", "eject")):
            if call in body:
                self.emit("crafter", kind, [list(pos) for pos in positions], "", 0)
                return True
        return False

    def tunnel_entries(self, node, positions):
        """Data for a Brass Tunnel's `be.getBehaviour(..)` statements: the mode (`ScrollOptionBehaviour.setValue` of a
        `SelectionMode`'s ordinal, saved as `ScrollValue`) and a side's filter (`SidedFilteringBehaviour.setFilter`,
        saved under `Filters` by side, an empty stack taking the filter off)."""
        if not all(self.blocks.get(tuple(int(v) for v in pos)) == "create:brass_tunnel" for pos in positions):
            return None
        body = re.sub(r"\s+", " ", text(node))
        if match := re.search(r"getBehaviour\(ScrollOptionBehaviour\.TYPE\) ?\.setValue\( ?\w*\.?SelectionMode\.(\w+)\.ordinal\(\) ?\)", body):
            if match[1] in SELECTION_MODES:
                return {"ScrollValue": ["i", SELECTION_MODES.index(match[1])]}
        if match := re.search(r"getBehaviour\(SidedFilteringBehaviour\.TYPE\) ?\.setFilter\( ?Direction\.(\w+), ?([\w.]+) ?\)", body):
            stack = self.env.get(match[2])
            if match[2] == "ItemStack.EMPTY":
                return {"Filters": ["filters", {match[1].lower(): ""}]}
            if isinstance(stack, tuple) and stack[:1] == ("id",):
                return {"Filters": ["filters", {match[1].lower(): stack[1]}]}
        return None

    def press_burst(self, node):
        """The arguments of the `particles` row for `PressingBehaviour.makePressingParticleEffect(pos, stack)` and
        `makeCompactingParticleEffect(pos, stack)`: the item particles of one press stroke.

        The pressing burst is `getParticleAmount()` (the press: 15) particles at `pos` less a quarter block, thrown up
        at 1/8 with `offsetRandomly(.125)` across; the compacting one 20 at `pos`, up at 1/4, `.175` across. Both zero
        the vertical part of the random offset (`multiply(1, 0, 1)`).
        """
        param, body = self.lambda_body(node)
        for call in method_calls_all(body) if body is not None else ():
            name, _, args = invocation(call)
            at = self.value(args[0]) if len(args) == 2 else UNKNOWN
            if not numbers(at, 3):
                continue
            if name == "makePressingParticleEffect":
                return [[at[0], at[1] - 0.25, at[2]], [0, 0.125, 0], False, 15, 1, 0.125, True]
            if name == "makeCompactingParticleEffect":
                return [list(at), [0, 0.25, 0], False, 20, 1, 0.175, True]
        return None

    def fluid_op(self, node):
        """`[kind, fluid id, amount]` for a lambda that fills or drains a tank, or None.

        The `IFluidHandler` of a tank block (`ifh.fill(stack, EXECUTE)`, `ifh.drain(amount, EXECUTE)`), the tank
        behind `getTankInventory()` and `CreativeSmartFluidTank.setContainedFluid(stack)` all act on the controller.
        """
        param, body = self.lambda_body(node)
        if body is None:
            return None
        for call in method_calls_all(body):
            name, _, args = invocation(call)
            if name in {"fill", "drain"} and len(args) == 2 and text(args[1]).endswith("FluidAction.EXECUTE"):
                value = self.value(args[0])
                if name == "fill" and isinstance(value, tuple) and value[:1] == ("fluid",) and value[2] > 0:
                    return ["fill", value[3], value[2]]
                if name == "drain" and isinstance(value, int) and not isinstance(value, bool) and value > 0:
                    return ["drain", "", value]
            if name == "setContainedFluid" and len(args) == 1:
                value = self.value(args[0])
                if isinstance(value, tuple) and value[:1] == ("fluid",):
                    return ["set", value[3], 0]
        return None

    def select(self, name, values):
        x, y, z = self.dimensions
        if name == "everywhere":
            return box((0, 0, 0), (x - 1, y - 1, z - 1))
        if name == "layer" and numbers(values, 1):
            return box((0, values[0], 0), (x - 1, values[0], z - 1))
        if name == "layersFrom" and numbers(values, 1):
            return box((0, values[0], 0), (x - 1, y - 1, z - 1))
        if name == "layers" and numbers(values, 2):
            return box((0, values[0], 0), (x - 1, values[0] + values[1] - 1, z - 1))
        if name == "position":
            pos = vector("at", values)
            return [pos] if pos is not UNKNOWN else UNKNOWN
        if name in {"fromTo", "cuboid"}:
            if numbers(values, 6):
                return box(values[:3], values[3:])
            if len(values) == 2 and all(isinstance(v, tuple) for v in values):
                end = tuple(a + b for a, b in zip(*values)) if name == "cuboid" else values[1]
                return box(values[0], end)
        if name == "column" and numbers(values, 2):
            return box((values[0], 0, values[1]), (values[0], y - 1, values[1]))
        return UNKNOWN

    def world(self, name, values, args):
        if name == "getHolderLookupProvider":
            return UNKNOWN  # a registry handle `put`s pass on; the saved data is what matters
        selected = values[0] if values else UNKNOWN
        section = values[1] if len(values) > 1 else UNKNOWN
        if name in {"showSection", "showIndependentSection", "showIndependentSectionImmediately", "showSectionAndMerge"} and isinstance(selected, list):
            direction = DIRECTIONS.get(section) if isinstance(section, str) else None
            if name == "showSectionAndMerge" and len(values) > 2 and isinstance(values[2], int):
                section = values[2]
            elif name.startswith("showIndependent"):
                section = self.next_section
                self.next_section += 1
            else:
                section = 0
            self.emit("show", section, selected, direction)
            return section
        # `glueBlockOnto(pos, side, link)`: `DisplayWorldSectionInstruction(5, side, select.position(pos), link, pos)`, a block
        # that fades in and merges onto the independent section `link` (as `showSectionAndMerge` does).
        if name == "glueBlockOnto" and numbers(selected, 3) and len(values) == 3 and isinstance(values[2], int):
            self.emit("show", values[2], [selected], DIRECTIONS.get(section) if isinstance(section, str) else None)
            return UNKNOWN
        # `configureStabilization(link, anchor)`: `WorldSectionElement.stabilizeRotation(anchor)`.
        if name == "configureStabilization" and isinstance(selected, int) and numbers(section, 3):
            self.emit("stabilize", selected, list(section))
            return UNKNOWN
        # `animateTrainStation(pos, present)` is `modifyBlockEntityNBT(.., c -> c.putBoolean("ForceFlag", present))`: a
        # virtual station's `trainPresent`, which raises its flag.
        if name == "animateTrainStation" and numbers(selected, 3) and isinstance(section, bool):
            self.emit("nbt", [selected], {"ForceFlag": ["b", section]})
            return UNKNOWN
        # `conductorBlaze(pos, conductor)` puts `TrainHat`, which the burner draws.
        if name == "conductorBlaze" and numbers(selected, 3) and isinstance(section, bool):
            self.emit("nbt", [selected], {"TrainHat": ["b", section]})
            return UNKNOWN
        if name == "makeSectionIndependent" and isinstance(selected, list):
            section = self.next_section
            self.next_section += 1
            self.emit("hide", selected)
            self.emit("show", section, selected)
            return section
        if name == "hideSection" and isinstance(selected, list):
            self.emit("hide", selected, DIRECTIONS.get(section) if isinstance(section, str) else None)
            return UNKNOWN
        if name == "hideIndependentSection" and isinstance(selected, int):
            self.emit("hide_section", selected, DIRECTIONS.get(section) if isinstance(section, str) else None)
            return UNKNOWN
        if name == "moveSection" and isinstance(selected, int) and isinstance(section, tuple) and len(values) == 3 and isinstance(values[2], int):
            self.emit("move", selected, section, values[2])
            return UNKNOWN
        if name == "rotateSection" and isinstance(selected, int) and numbers(values[1:], 4):
            self.emit("rotate", selected, values[1:4], values[4])
            return UNKNOWN
        if name == "configureCenterOfRotation" and isinstance(selected, int) and isinstance(section, tuple):
            self.emit("pivot", selected, section)
            return UNKNOWN
        if name in {"setBlocks", "replaceBlocks", "setBlock"} and isinstance(section, tuple) and section[0] == "id":
            if isinstance(selected, tuple):
                selected = [selected]
            if isinstance(selected, list):
                self.emit("block", selected, section[1], section[2])
                return UNKNOWN
        if name == "destroyBlock" and isinstance(selected, tuple):
            self.emit("block", [selected], "minecraft:air", {})
            return UNKNOWN
        if name == "restoreBlocks" and isinstance(selected, list):
            self.emit("restore", selected)
            return UNKNOWN
        if name == "cycleBlockProperty" and isinstance(section, str) and isinstance(selected, (tuple, list)):
            self.emit("properties", [selected] if isinstance(selected, tuple) else selected, {section: None})
            return UNKNOWN
        # `s -> s.hasProperty(RedStoneWireBlock.POWER) ? s.setValue(RedStoneWireBlock.POWER, 15) : s`: the wires in the selection.
        if name == "modifyBlocks" and isinstance(selected, list) and len(args) > 1 and args[1].type == "lambda_expression" \
                and (powered := re.fullmatch(r"\w+->\w+\.hasProperty\(RedStoneWireBlock\.POWER\)\?\w+\.setValue\(RedStoneWireBlock\.POWER,(\d+)\):\w+",
                                             re.sub(r"\s+", "", text(args[1])))):
            wires = [pos for pos in selected if self.blocks.get(tuple(int(v) for v in pos)) == "minecraft:redstone_wire"]
            if wires:
                self.emit("properties", wires, {"power": powered[1]})
            return UNKNOWN
        if name in {"modifyBlock", "modifyBlocks"} and isinstance(selected, (tuple, list)) and len(args) > 1 and args[1].type == "lambda_expression":
            param = text(field(args[1], "parameters"))
            if param.isidentifier():
                before = self.env.get(param, UNKNOWN)
                self.env[param] = ("id", "", {})
                changed = self.value(field(args[1], "body"))
                self.env[param] = before
                if isinstance(changed, tuple) and changed[0] == "id":
                    positions = [selected] if isinstance(selected, tuple) else selected
                    if any(isinstance(spec, dict) for spec in changed[2].values()):
                        # Reads the old state: `ponder_assets.expand_properties` resolves it against the structure.
                        self.emit("update", positions, changed[1], changed[2])
                    elif changed[1]:
                        self.emit("block", positions, changed[1], changed[2])
                    elif changed[2]:
                        self.emit("properties", positions, changed[2])
                    return UNKNOWN
        if name in {"setKineticSpeed", "multiplyKineticSpeed"} and isinstance(selected, list) and isinstance(section, (int, float)):
            self.emit("speed" if name == "setKineticSpeed" else "multiply_speed", selected, section)
            return UNKNOWN
        if name == "modifyKineticSpeed" and isinstance(selected, list) and len(args) == 2 and args[1].type == "lambda_expression":
            param = text(field(args[1], "parameters"))
            if param.isidentifier():
                before = self.env.get(param, UNKNOWN)
                self.env[param] = 0.0
                base = self.value(field(args[1], "body"))
                self.env[param] = 1.0
                scaled = self.value(field(args[1], "body"))
                self.env[param] = before
                if numbers([base, scaled], 2):
                    self.emit("affine_speed", selected, scaled - base, base)
                    return UNKNOWN
        # `createItemOnBelt(pos, side, stack)` returns the item's `ElementLink`; `createItemOnBeltLike` is void. The
        # belt (or depot) carries the item from there (`rules::ponder_belt`).
        if name in {"createItemOnBelt", "createItemOnBeltLike"} and len(values) == 3 and numbers(selected, 3)                 and isinstance(values[2], tuple) and values[2][0] == "id":
            link = self.next_link
            self.next_link += 1
            self.emit("belt_put", link, list(selected), values[2][1])
            # `createItemOnBelt` and `createItemOnBeltLike` end with `flapFunnel(beltLocation.above(), true)`.
            self.emit("flap", [selected[0], selected[1] + 1, selected[2]], True)
            return ("link", link)
        if name == "removeItemsFromBelt" and len(values) == 1 and numbers(selected, 3):
            self.emit("belt_remove", list(selected))
            return UNKNOWN
        if name == "stallBeltItem" and len(values) == 2 and isinstance(selected, tuple) and selected[0] == "link"                 and isinstance(section, bool):
            self.emit("belt_stall", selected[1], section)
            return UNKNOWN
        if name == "changeBeltItemTo" and len(values) == 2 and isinstance(selected, tuple) and selected[0] == "link"                 and isinstance(section, tuple) and section[0] == "id":
            self.emit("belt_change", selected[1], section[1])
            return UNKNOWN
        # `createItemEntity(location, motion, stack)` returns the entity's `ElementLink`; `modifyEntity(link,
        # Entity::discard)` and `modifyEntities(ItemEntity.class, Entity::discard)` remove it (`item_end`).
        if name == "createItemEntity" and len(values) == 3:
            stack, motion = values[2], section
            if numbers(selected, 3) and isinstance(stack, tuple) and stack[0] == "id" and isinstance(motion, tuple) and numbers(motion, 3):
                link = self.next_link
                self.next_link += 1
                self.emit("item", stack[1], selected, motion, 40, link)
                return ("link", link)
        if name == "modifyEntity" and len(args) == 2 and text(args[1]) == "Entity::discard":
            if isinstance(selected, tuple) and selected[0] == "link":
                if selected[1] in self.mobs:
                    self.emit("entity_hide", selected[1], None)
                else:
                    self.emit("item_end", selected[1])
                return UNKNOWN
        # `createEntity(w -> ...)` of a mob: drawn as the living entity it is (`rules::ponder_entities`).
        if name == "createEntity" and len(args) == 1 and args[0].type == "lambda_expression":
            made = self.create_mob(args[0])
            if made:
                new = self.next_link
                self.next_link += 1
                self.mobs[new] = made[0]
                self.emit("mob", new, *made)
                return ("link", new)
        # `modifyEntity(item, e -> e.setDeltaMovement(...))`: the item entity's velocity from now on.
        if name == "modifyEntity" and len(args) == 2 and isinstance(selected, tuple) and selected[0] == "link" \
                and args[1].type == "lambda_expression":
            body = field(args[1], "body")
            param = text(field(args[1], "parameters"))
            if body is not None and body.type == "method_invocation":
                called, target_node, call_args = invocation(body)
                if called == "setDeltaMovement" and text(target_node) == param:
                    motion = [self.value(arg) for arg in call_args]
                    if len(motion) == 1 and numbers(motion[0], 3):
                        motion = list(motion[0])
                    if numbers(motion, 3):
                        self.emit("item_motion", selected[1], [float(v) for v in motion])
                        return UNKNOWN
            # `((Sheep) e).setSheared(true)`: a sheep drops its wool.
            if re.fullmatch(r"\(\(Sheep\)\w+\)\.setSheared\(true\)", re.sub(r"\s+", "", text(body))) \
                    and selected[1] in self.mobs:
                self.emit("mob_data", selected[1], "Sheared", ["b", True])
                return UNKNOWN
        if name == "modifyEntities" and len(args) == 2 and text(args[0]) == "Blaze.class" and text(args[1]) == "Entity::discard":
            for link, kind in self.mobs.items():
                if kind == "minecraft:blaze":
                    self.emit("entity_hide", link, None)
            return UNKNOWN
        # `SuperGlueEntity`: the glue is drawn from the `glue` rows, which are particles; there is no entity to remove.
        if name == "modifyEntities" and len(args) == 2 and text(args[0]) == "SuperGlueEntity.class" and text(args[1]) == "Entity::discard":
            self.inert["world.modifyEntities (glue)"] += 1
            return UNKNOWN
        # `modifyEntities(ItemEntity.class, ie -> ie.setItem(stack))`: every item entity becomes the stack.
        if name == "modifyEntities" and len(args) == 2 and text(args[0]) == "ItemEntity.class" \
                and args[1].type == "lambda_expression":
            body = field(args[1], "body")
            if body is not None and body.type == "method_invocation":
                called, target_node, call_args = invocation(body)
                if called == "setItem" and len(call_args) == 1:
                    stack = self.value(call_args[0])
                    if isinstance(stack, tuple) and stack[:1] == ("id",):
                        self.emit("item_set", stack[1])
                        return UNKNOWN
        if name == "modifyEntities" and len(args) == 2 and text(args[0]) == "ItemEntity.class" and text(args[1]) == "Entity::discard":
            self.emit("item_end", 0)
            return UNKNOWN
        # `modifyEntities(ItemEntity.class, e -> { if (e.getY() < 1) e.discard(); })` clears the items the scene's own machines
        # dropped to the floor (a saw's or a basin's output); the player makes none of those, so there is nothing to clear.
        if name == "modifyEntities" and len(args) == 2 and text(args[0]) == "ItemEntity.class" \
                and re.sub(r"\s+", "", text(args[1])) == "e->{if(e.getY()<1)e.discard();}":
            self.inert["world.modifyEntities (items on the floor)"] += 1
            return UNKNOWN
        # `changeSignalState(pos, state)`: `State` saved by name, which the signal's indicator reads.
        if name == "changeSignalState" and numbers(selected, 3) and isinstance(section, str) and section.upper() in SIGNAL_STATES:
            self.emit("nbt", [selected], {"State": ["s", section.upper()]})
            return UNKNOWN
        # `animateBogey(pos, distance, duration)`: `AbstractBogeyBlockEntity.animate` for `duration + 1` ticks of
        # `distance / (duration + 1)`, the last of them 0, so the bogey has moved `distance * duration / (duration + 1)` when it ends.
        if name == "animateBogey" and numbers(selected, 3) and numbers(values[1:], 2) and values[2] >= 0:
            self.emit("animate", "bogey", list(selected), values[1] * values[2] / (values[2] + 1), int(values[2]) + 1)
            return UNKNOWN
        # `setFilterData(selection, class, stack)`: `FilteringBehaviour.setFilter`, saved as the block entity's `Filter`.
        if name == "setFilterData" and len(values) == 3 and isinstance(values[2], tuple) and values[2][0] == "id":
            positions = [selected] if numbers(selected, 3) else selected
            if isinstance(positions, list) and positions:
                self.emit("nbt", positions, {"Filter": ["item", values[2][1]]})
                return UNKNOWN
        # `flapFunnel(pos, outward)`: `FunnelBlockEntity.flap(!outward)`.
        if name == "flapFunnel" and len(values) == 2 and numbers(selected, 3) and isinstance(section, bool):
            self.emit("flap", list(selected), section)
            return UNKNOWN
        # The Ponder library's `incrementBlockBreakingProgress(pos)`: the stage shown is the number of calls less one,
        # and the tenth call breaks the block (`addBlockDestroyEffects`, `destroyBlock`) and starts over.
        if name == "incrementBlockBreakingProgress" and numbers(selected, 3):
            key = tuple(selected)
            calls = self.breaking.get(key, 0) + 1
            if calls == 10:
                self.breaking.pop(key, None)
                self.emit("destroy", list(key))
                self.emit("block", [key], "minecraft:air", {})
                self.emit("crack", list(key), -1)
            else:
                self.breaking[key] = calls
                self.emit("crack", list(key), calls - 1)
            return UNKNOWN
        # `modifyBlockEntityNBT(selection, class, nbt -> ...)`: the `put*` calls of the lambda, applied to the block
        # entity's data (the renderers read the same keys Create saves).
        if name == "modifyBlockEntityNBT" and len(args) >= 3 and args[2].type == "lambda_expression":
            positions = [selected] if isinstance(selected, tuple) and numbers(selected, 3) else selected
            entries = self.nbt_entries(args[2]) if isinstance(positions, list) else None
            if entries is not None:
                if entries:
                    self.emit("nbt", positions, entries)
                return UNKNOWN
        # `modifyBlockEntity(pos, class, be -> ...)`: the statements known to change what a renderer draws.
        if name == "modifyBlockEntity" and len(args) == 3 and args[2].type == "lambda_expression":
            positions = [selected] if isinstance(selected, tuple) and numbers(selected, 3) else selected
            if isinstance(positions, list) and positions:
                # `be.onSpeedChanged(0)` on a Fluid Valve restarts the pipes' flow, like `propagatePipeChange`: nothing here draws it.
                if re.fullmatch(r"\w+->\w+\.onSpeedChanged\(0\)", re.sub(r"\s+", "", text(args[2]))):
                    self.inert["world.onSpeedChanged"] += 1
                    return UNKNOWN
                if self.crafter_rows(args[2], positions):
                    return UNKNOWN
                entries = self.tunnel_entries(args[2], positions) or self.entity_entries(args[2])
                if entries:
                    self.emit("nbt", positions, entries)
                    return UNKNOWN
                # A Factory Gauge's panels are changed through `PANEL_HELPERS`; what is left here sets an item on a panel
                # that isn't there.
                if text(args[1]) == "FactoryPanelBlockEntity.class":
                    self.inert["world.modifyBlockEntity (factory panel)"] += 1
                    return UNKNOWN
                if self.scripted_entity(args[2], positions):
                    return UNKNOWN
                burst = self.press_burst(args[2])
                if burst:
                    self.emit("particles", "item", *burst)
                    return UNKNOWN
                # Fluid in a Fluid Tank: the tank rules (`rules::ponder_fluid`) replay it.
                fluid = self.fluid_op(args[2])
                if fluid and all(self.blocks.get(tuple(int(v) for v in pos)) in TANKS | VESSELS for pos in positions):
                    self.emit("fluid", positions, *fluid)
                    return UNKNOWN
        # `setCraftingResult(crafter, stack)` is `setScriptedResult`; `connectCrafterInvs(a, b)` toggles the two crafters'
        # joined inventory (`ConnectedInputHandler.toggleConnection`). The replay of the crafters is `rules::ponder_crafter`.
        if name == "setCraftingResult" and numbers(selected, 3) and isinstance(section, tuple) and section[:1] == ("id",):
            self.emit("crafter", "result", [list(selected)], section[1], section[3] if len(section) > 3 else 1)
            return UNKNOWN
        if name == "connectCrafterInvs" and numbers(selected, 3) and numbers(section, 3):
            self.emit("crafter", "connect", [list(selected), list(section)], "", 0)
            return UNKNOWN
        # `setDisplayBoardText(board, line, text)` is `FlapDisplayBlockEntity.applyTextManually` and `dyeDisplayBoard`
        # `setColour` (white clears it): the board's controller shows them.
        if name == "setDisplayBoardText" and numbers(selected, 3) and isinstance(section, int) and len(values) == 3 \
                and isinstance(values[2], tuple) and values[2][:1] in {("text",), ("lang",), ("name",), ("parts",)}:
            self.emit("board", "text", [list(selected)], section, text_parts(values[2]))
            return UNKNOWN
        if name == "dyeDisplayBoard" and numbers(selected, 3) and isinstance(section, int) and len(values) == 3 \
                and isinstance(values[2], str):
            self.emit("board", "dye", [list(selected)], section, values[2])
            return UNKNOWN
        # `flashDisplayLink(pos)` is `LinkWithBulbBlockEntity.pulse`: the bulb glows from now on.
        if name == "flashDisplayLink" and numbers(selected, 3):
            self.emit("pulse", [selected])
            return UNKNOWN
        # `toggleControls(pos)` is `cycleBlockProperty(pos, ControlsBlock.VIRTUAL)`.
        if name == "toggleControls" and numbers(selected, 3):
            self.emit("properties", [selected], {"virtual": None})
            return UNKNOWN
        # `propagatePipeChange(pos)` is `onSpeedChanged(0)` on the pump: it only restarts the pipes' flow, which
        # nothing here draws, so there is nothing to show.
        if name == "propagatePipeChange" and numbers(selected, 3):
            self.inert["world.propagatePipeChange"] += 1
            return UNKNOWN
        if name == "toggleRedstonePower" and isinstance(selected, list):
            self.emit("toggle", selected)
            return UNKNOWN
        # `pte.getPressingBehaviour().start(Mode.BELT)`: the press head's stroke (PressingBehaviour.start).
        if name == "modifyBlockEntity" and isinstance(selected, tuple) and len(args) == 3 and args[2].type == "lambda_expression":
            started = re.search(r"\.getPressingBehaviour\(\)\s*\.start\(\s*Mode\.(WORLD|BELT|BASIN)\s*\)", text(args[2]))
            if started and numbers(selected, 3):
                self.emit("press", [selected], started[1].lower())
                return UNKNOWN
            # `startProcessingBasin()` is `pressingBehaviour.start(Mode.BASIN)`.
            if re.fullmatch(r"\w+\s*->\s*\w+\.startProcessingBasin\(\)", re.sub(r"\s+", " ", text(args[2]))) and numbers(selected, 3):
                self.emit("press", [selected], "basin")
                return UNKNOWN
        # `instructArm(armLocation, phase, heldItem, targetedPoint)`: `ArmBlockEntity.Phase`, `ItemStack.EMPTY` for none.
        if name == "instructArm" and len(values) == 4 and isinstance(selected, tuple) and numbers(selected, 3)                 and isinstance(section, str) and isinstance(values[3], int):
            held = values[2][1] if isinstance(values[2], tuple) and values[2][0] == "id" else None
            self.emit("arm", list(selected), section.upper(), held, values[3])
            return UNKNOWN
        # `CreateSceneBuilder.WorldInstructions`: `AnimateBlockEntityInstruction.bearing / pulley / deployer`.
        if name in ANIMATED and isinstance(selected, tuple) and numbers(selected, 3) and numbers(values[1:], 2):
            self.emit("animate", ANIMATED[name], list(selected), values[1], max(0, int(values[2])))
            return UNKNOWN
        self.unhandled[f"world.{name}"] += 1
        if os.environ.get("PONDER_DEBUG"):
            print("UNHANDLED", name, self.key, self.tick, re.sub(r"\s+"," "," | ".join(text(a) for a in args))[:900], file=sys.stderr)
        return UNKNOWN


NBT_TYPES = {"putInt": "i", "putFloat": "f", "putDouble": "f", "putLong": "i", "putByte": "i", "putShort": "i",
             "putBoolean": "b", "putString": "s"}


def method_calls_all(node):
    return (child for child in walk(node) if child.type == "method_invocation")


ANIMATED = {"rotateBearing": "bearing", "movePulley": "pulley", "moveDeployer": "deployer"}
SIGNAL_STATES = {"RED", "YELLOW", "GREEN", "INVALID"}

# `ParrotPose` classes by name, as the player knows them (`rules::ponder_entities::Pose`).
POSES = {"FacePointOfInterestPose": "poi", "FaceCursorPose": "cursor", "DancePose": "dance", "FlappyPose": "flap"}
CARTS = {"Minecart": "minecart", "MinecartChest": "chest", "MinecartFurnace": "furnace"}
MOBS = {"sheep", "blaze"}

DIRECTIONS = {"up": (0, 1, 0), "down": (0, -1, 0), "north": (0, 0, -1),
              "south": (0, 0, 1), "east": (1, 0, 0), "west": (-1, 0, 0)}


HIGHLIGHTS = {"showFilterSlotInput", "showScrollInput", "showCenteredScrollInput", "showRepeaterScrollInput"}


def highlight_box(name, values):
    """`(low, high)` of the box `PonderOverlayInstructions.<name>` outlines, from the bytecode of the Ponder library:

    - `showFilterSlotInput(location, duration)`: 0.1 either way; `(location, side, duration)`: the location moved
      0.0234375 into the block and `VecHelper.axisAlingedPlaneOf(side)` (1 on the axes across `side`) * 0.0859375.
    - `showScrollInput(location, side, duration)`: 0.0625 along `side`'s axis, 0.25 across it;
      `showCenteredScrollInput(pos, side, duration)` is that at the block's surface on `side`.
    - `showRepeaterScrollInput(pos, duration)`: (1/6, 0.0625, 1/6) around the bottom surface raised 0.1875.
    """
    if not values or not isinstance(values[-1], int) or isinstance(values[-1], bool):
        return None
    sides = [v for v in values if isinstance(v, str) and v in DIRECTIONS]
    side = sides[0] if sides else None
    if name == "showRepeaterScrollInput" and len(values) == 2 and numbers(values[0], 3):
        centre = vector("blockSurface", [values[0], "down"])
        centre = (centre[0], centre[1] + 0.1875, centre[2])
        extent = (1 / 6, 0.0625, 1 / 6)
    elif name == "showFilterSlotInput" and len(values) == 2 and numbers(values[0], 3):
        centre, extent = values[0], (0.1, 0.1, 0.1)
    elif name == "showFilterSlotInput" and len(values) == 3 and numbers(values[0], 3) and side:
        centre = tuple(c - 0.0234375 * n for c, n in zip(values[0], DIRECTIONS[side]))
        extent = tuple((1 - abs(n)) * 0.0859375 for n in DIRECTIONS[side])
    elif name in {"showScrollInput", "showCenteredScrollInput"} and len(values) == 3 and side and numbers(values[0], 3):
        centre = values[0] if name == "showScrollInput" else vector("blockSurface", [values[0], side])
        extent = tuple(0.0625 if n else 0.25 for n in map(abs, DIRECTIONS[side]))
    else:
        return None
    if centre is UNKNOWN:
        return None
    return (tuple(c - e for c, e in zip(centre, extent)), tuple(c + e for c, e in zip(centre, extent)))


AABB_METHODS = {"move", "inflate", "deflate", "contract", "expandTowards", "getCenter"}


def aabb_method(box, name, values):
    """`AABB.move`, `inflate`, `deflate`, `contract`, `expandTowards` and `getCenter` of a `("aabb", low, high)`."""
    _, low, high = box
    if name == "getCenter" and not values:
        return tuple((a + b) / 2 for a, b in zip(low, high))
    if len(values) == 1 and isinstance(values[0], tuple) and numbers(values[0], 3):
        values = list(values[0])
    elif len(values) == 1 and isinstance(values[0], (int, float)) and not isinstance(values[0], bool) and name in {"inflate", "deflate"}:
        values = [values[0]] * 3
    if not numbers(values, 3):
        return UNKNOWN
    low, high = list(low), list(high)
    for axis, amount in enumerate(values):
        if name == "move":
            low[axis] += amount
            high[axis] += amount
        elif name in {"inflate", "deflate"}:
            amount = amount if name == "inflate" else -amount
            low[axis] -= amount
            high[axis] += amount
        elif name == "expandTowards":
            # Towards a negative amount the low side grows, towards a positive one the high side.
            if amount < 0:
                low[axis] += amount
            else:
                high[axis] += amount
        else:
            # `contract` shrinks: a negative amount raises the low side, a positive one lowers the high side.
            if amount < 0:
                low[axis] -= amount
            else:
                high[axis] -= amount
    return ("aabb", tuple(low), tuple(high))


def java_text(value):
    """`"" + value` as Java writes it: a whole number without a point."""
    if isinstance(value, float) and value == int(value):
        return str(int(value))
    return str(value)


def text_parts(value):
    """The parts of a board's text: `[["lit", text], ["lang", key], ["name", item]]`."""
    kind = value[0]
    if kind == "parts":
        return value[1]
    if kind == "text":
        return [["lit", value[1]]] if value[1] else []
    return [[kind if kind != "text" else "lit", value[1]]]


def numbers(values, length):
    return isinstance(values, (list, tuple)) and len(values) == length and all(isinstance(value, (int, float)) for value in values)


def vector(name, values):
    if name in {"of", "at"} and numbers(values, 3):
        return tuple(values)
    if name == "at" and len(values) == 1 and isinstance(values[0], tuple):
        return values[0]
    if name in {"topOf", "centerOf", "blockSurface"}:
        direction = values[-1] if values and isinstance(values[-1], str) else "up"
        coordinates = values[:-1] if values and isinstance(values[-1], str) else values
        pos = vector("at", coordinates)
        if pos is not UNKNOWN:
            offset = DIRECTIONS.get(direction, (0, 0, 0)) if name != "centerOf" else (0, 0, 0)
            return tuple(a + (1 + b) * 0.5 for a, b in zip(pos, offset))
    if values and isinstance(values[0], tuple) and len(values[0]) == 3:
        origin, *rest = values
        alias = {"above": "up", "below": "down"}.get(name, name)
        direction = DIRECTIONS.get(alias, DIRECTIONS.get(rest[0]) if rest and isinstance(rest[0], str) else None)
        if direction is not None and (alias in DIRECTIONS or name == "relative"):
            length = next((value for value in rest if isinstance(value, (int, float))), 1)
            return tuple(a + b * length for a, b in zip(origin, direction))
        if name in {"add", "offset", "subtract", "substract"}:
            offset = rest[0] if len(rest) == 1 and isinstance(rest[0], tuple) else rest
            if numbers(offset, 3):
                sign = 1 if name in {"add", "offset"} else -1
                return tuple(a + sign * b for a, b in zip(origin, offset))
        if name == "distanceTo" and len(rest) == 1 and isinstance(rest[0], tuple) and numbers(rest[0], 3):
            return sum((a - b) ** 2 for a, b in zip(origin, rest[0])) ** 0.5
        if name == "scale" and numbers(rest, 1):
            return tuple(a * rest[0] for a in origin)
    return UNKNOWN


def box(start, end):
    if not numbers(start, 3) or not numbers(end, 3):
        return UNKNOWN
    axes = [range(int(min(a, b)), int(max(a, b)) + 1) for a, b in zip(start, end)]
    return list(product(*axes))


def selection_bounds(points):
    axes = list(zip(*points))
    return tuple(map(min, axes)), tuple(max(axis) + 1 for axis in axes)


def structure(data):
    """The size, block names and `(position, palette index)`s of a gzipped structure file."""
    raw = gzip.decompress(data)
    at = 0

    def take(form):
        nonlocal at
        values = struct.unpack_from(">" + form, raw, at)
        at += struct.calcsize(">" + form)
        return values[0] if len(values) == 1 else values

    def string():
        nonlocal at
        length = take("H")
        at += length
        return raw[at - length:at].decode("utf-8", "replace")

    def payload(kind):
        if kind in range(1, 7):
            return take("bhiqfd"[kind - 1])
        if kind in (7, 11, 12):
            return [take({7: "b", 11: "i", 12: "q"}[kind]) for _ in range(take("i"))]
        if kind == 8:
            return string()
        if kind == 9:
            element, length = take("bi")
            return [payload(element) for _ in range(length)]
        if kind != 10:
            raise ValueError(f"unknown NBT tag {kind}")
        compound = {}
        while child := take("b"):
            name = string()
            compound[name] = payload(child)
        return compound

    kind = take("b")
    string()
    root = payload(kind)
    return root["size"], [state["Name"] for state in root["palette"]], [(b["pos"], b["state"]) for b in root["blocks"]]


def generate(create, jar, output):
    from zipfile import ZipFile
    from tree_sitter import Language, Parser
    import tree_sitter_java

    parser = Parser(Language(tree_sitter_java.language()))
    parse = lambda path: parser.parse(path.read_bytes()).root_node
    directory = create / "infrastructure/ponder"
    registry = Registry(create)
    SELECTION_MODES[:] = selection_modes(create)
    index = registrations(parse(directory / "AllCreatePonderScenes.java"), registry)
    groups = tags(parse(directory / "AllCreatePonderTags.java"), registry)
    method_groups = {}
    for path in (directory / "scenes").rglob("*.java"):
        for method in (n for n in walk(parse(path)) if n.type == "method_declaration"):
            method_groups.setdefault(path.stem, {})[text(field(method, "name"))] = method
    missing, unhandled, inert = [], Counter(), Counter()
    with ZipFile(jar) as archive:
        lang = json.loads(archive.read("assets/create/lang/en_us.json"))
        for (path, reference), scene in index.items():
            owner, method = reference.split("::")
            size, palette, blocks = structure(archive.read(f"assets/create/ponder/{path}.nbt"))
            helpers = method_groups[owner]
            script = Storyboard(registry, helpers[method], helpers, size,
                                {tuple(pos): palette[index] for pos, index in blocks})
            key = script.key
            if key is None or f"create.ponder.{key}.header" not in lang:
                missing.append((path, reference, key))
                continue
            prefix = f"create.ponder.{key}."
            captions = [code for code in lang if code.startswith(prefix + "text_")]
            used = set()
            for op in script.ops:
                if op[1] == "caption":
                    source = op.pop()
                    if not op[-1]:
                        op.pop()
                    fallback = prefix + op[2]
                    op[2] = next((code for code in captions if code not in used and lang[code] == source), fallback)
                    used.add(op[2])
            scene.update(key=key, bounds=script.bounds, scale=script.scale,
                         offset=script.offset, duration=script.tick, ops=script.ops)
            scene["tags"] = [groups[tag]["id"] for tag in scene["tags"]]
            unhandled.update(script.unhandled)
            inert.update(script.inert)
        if missing:
            raise ValueError(f"Unmatched Java scenes: {missing}")
    scenes = list(index.values())
    rows = lambda entries: ",\n".join(json.dumps(entry, separators=(",", ":")) for entry in entries)
    document = f'{{"tags":[\n{rows(groups.values())}\n],"scenes":[\n{rows(scenes)}\n]}}\n'
    # Rust, not a file of its own: the launcher's build takes only Rust files from `src/`.
    assert '"#' not in document
    output.write_text(f'{HEADER}r#"{document}"#;\n', encoding="utf-8")
    print(f"{len(scenes)} registered storyboards and {len(groups)} Ponder tags")
    print("Unsupported source operations:", dict(unhandled))
    print("Instructions with nothing to draw:", dict(inert))


HEADER = """\
// @generated by tools/ponder-storyboards from Create's Ponder storyboards (MIT). Do not edit.

/// The tags and scenes, as JSON. It names Create's schematics and captions; both are read from
/// the player's jar.
pub const STORYBOARDS: &str = """


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("source", type=Path, help="Create checkout at mc1.21.1-6.0.10")
    cli.add_argument("jar", type=Path)
    cli.add_argument(
        "--output",
        type=Path,
        default=Path(__file__).parents[2] / "create/src/engine/src/ponder/storyboards.rs",
    )
    args = cli.parse_args()
    generate(args.source / "src/main/java/com/simibubi/create", args.jar, args.output)
