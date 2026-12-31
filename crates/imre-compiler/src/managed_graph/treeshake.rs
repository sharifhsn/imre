//! Reachability-based tree-shaking for the managed `Imre.Managed` runtime.

use cilly::{
    Assembly, BasicBlock, CILNode, CILRoot, ClassRef, Const, FieldDesc, FnSig, Interned,
    MethodImpl, MethodRef, StaticFieldDesc, Type,
};
use std::collections::HashSet;

/// Subsystems of `Imre.Managed` required by a compiled application assembly.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ManagedRuntimeFeatures {
    pub has_deopt: bool,
    pub has_bytearray: bool,
    pub has_bytes: bool,
    pub has_intlist: bool,
    pub has_intlist_slice: bool,
    pub has_strintmap: bool,
    pub has_pydict: bool,
    pub has_pyset: bool,
    pub has_dict_gather: bool,
    pub has_instance: bool,
    pub has_text_io: bool,
    pub has_text_format_writers: bool,
    pub has_bytes_io: bool,
    pub has_utf8_codec: bool,
    pub has_stream_close: bool,
    pub has_split: bool,
    pub has_argv: bool,
    pub has_input: bool,
    pub has_slice: bool,
    pub has_string_iter: bool,
    pub has_iter: bool,
    pub has_list_extend: bool,
    pub has_digit_ops: bool,
    pub has_strip: bool,
    pub has_concat: bool,
    pub has_join: bool,
    pub has_startswith: bool,
}

impl ManagedRuntimeFeatures {
    /// Returns `true` if `file_name` from `dotnet-runtime/` is required by this feature set.
    #[must_use]
    pub fn includes_file(self, file_name: &str) -> bool {
        match file_name {
            "BytesOps.cs" => {
                self.has_bytearray
                    || self.has_bytes
                    || self.has_list_extend
                    || self.has_string_iter
                    || self.has_iter
            }
            "PyByteArray.cs" => self.has_bytearray,
            "PyIntList.cs" | "PyIntListSlice.cs" => self.has_intlist,
            "StrIntMap.cs" => self.has_strintmap,
            "PyDict.cs" => self.has_pydict,
            "PySet.cs" => self.has_pyset,
            "PyKeyComparer.cs" => self.has_pydict || self.has_pyset,
            "Mappings.cs" => self.has_strintmap || self.has_pydict || self.has_pyset,
            "Instance.cs" => self.has_instance,
            _ => true,
        }
    }

    /// Returns the MSBuild `Features.props` file enabling only the needed `IMRE_HAS_*` defines.
    #[must_use]
    pub fn features_props_xml(self) -> String {
        let flags = [
            (self.has_deopt, "IMRE_HAS_DEOPT"),
            (self.has_bytearray, "IMRE_HAS_BYTEARRAY"),
            (self.has_bytes, "IMRE_HAS_BYTES"),
            (self.has_intlist, "IMRE_HAS_INTLIST"),
            (self.has_intlist_slice, "IMRE_HAS_INTLIST_SLICE"),
            (self.has_strintmap, "IMRE_HAS_STRINTMAP"),
            (self.has_pydict, "IMRE_HAS_PYDICT"),
            (self.has_pyset, "IMRE_HAS_PYSET"),
            (self.has_dict_gather, "IMRE_HAS_DICT_GATHER"),
            (self.has_instance, "IMRE_HAS_INSTANCE"),
            (self.has_text_io, "IMRE_HAS_TEXT_IO"),
            (self.has_text_format_writers, "IMRE_HAS_TEXT_FORMAT_WRITERS"),
            (self.has_bytes_io, "IMRE_HAS_BYTES_IO"),
            (self.has_utf8_codec, "IMRE_HAS_UTF8_CODEC"),
            (self.has_stream_close, "IMRE_HAS_STREAM_CLOSE"),
            (self.has_split, "IMRE_HAS_SPLIT"),
            (self.has_argv, "IMRE_HAS_ARGV"),
            (self.has_input, "IMRE_HAS_INPUT"),
            (self.has_slice, "IMRE_HAS_SLICE"),
            (self.has_string_iter, "IMRE_HAS_STRING_ITER"),
            (self.has_iter, "IMRE_HAS_ITER"),
            (self.has_list_extend, "IMRE_HAS_LIST_EXTEND"),
            (self.has_digit_ops, "IMRE_HAS_DIGIT_OPS"),
            (self.has_strip, "IMRE_HAS_STRIP"),
            (self.has_concat, "IMRE_HAS_CONCAT"),
            (self.has_join, "IMRE_HAS_JOIN"),
            (self.has_startswith, "IMRE_HAS_STARTSWITH"),
        ];
        let mut defines = String::from("$(DefineConstants)");
        for (enabled, name) in flags {
            if enabled {
                defines.push(';');
                defines.push_str(name);
            }
        }
        format!(
            "<Project>\n  <PropertyGroup>\n    <ImreTreeShaken>true</ImreTreeShaken>\n    <DefineConstants>{defines}</DefineConstants>\n  </PropertyGroup>\n</Project>\n"
        )
    }
}

pub(super) fn collect_runtime_features(asm: &Assembly) -> ManagedRuntimeFeatures {
    let mut collector = FeatureCollector {
        asm,
        features: ManagedRuntimeFeatures::default(),
        saw_dict_op: false,
        visited_types: HashSet::new(),
        visited_sigs: HashSet::new(),
        visited_classes: HashSet::new(),
        visited_methods: HashSet::new(),
        visited_fields: HashSet::new(),
        visited_statics: HashSet::new(),
        visited_nodes: HashSet::new(),
        visited_roots: HashSet::new(),
    };
    collector.collect();
    let mut features = collector.features;
    if features.has_intlist && features.has_slice {
        features.has_intlist_slice = true;
    }
    if collector.saw_dict_op && !features.has_strintmap {
        features.has_pydict = true;
    }
    if features.has_pyset || features.has_strintmap || features.has_pydict {
        features.has_iter = true;
    }
    if features.has_text_format_writers {
        features.has_text_io = true;
    }
    features
}

struct FeatureCollector<'a> {
    asm: &'a Assembly,
    features: ManagedRuntimeFeatures,
    saw_dict_op: bool,
    visited_types: HashSet<Interned<Type>>,
    visited_sigs: HashSet<Interned<FnSig>>,
    visited_classes: HashSet<Interned<ClassRef>>,
    visited_methods: HashSet<Interned<MethodRef>>,
    visited_fields: HashSet<Interned<FieldDesc>>,
    visited_statics: HashSet<Interned<StaticFieldDesc>>,
    visited_nodes: HashSet<Interned<CILNode>>,
    visited_roots: HashSet<Interned<CILRoot>>,
}

impl<'a> FeatureCollector<'a> {
    fn collect(&mut self) {
        for class_def in self.asm.class_defs().values() {
            if let Some(extends) = class_def.extends() {
                self.visit_class_ref(extends);
            }
            for &(ty, _, _) in class_def.fields() {
                self.visit_type(ty);
            }
            for sf in class_def.static_fields() {
                self.visit_type(sf.tpe);
            }
        }
        for method_def in self.asm.method_defs().values() {
            self.visit_sig(method_def.sig());
            if let Some(ov) = method_def.overrides() {
                self.visit_method_ref(ov);
            }
            match method_def.implementation() {
                MethodImpl::MethodBody { blocks, locals } => {
                    for &(_, ty) in locals {
                        self.visit_type_id(ty);
                    }
                    self.visit_blocks(blocks);
                }
                MethodImpl::AliasFor(target) => self.visit_method_ref(*target),
                MethodImpl::RegionBody {
                    blocks,
                    cleanup_blocks,
                    locals,
                    ..
                } => {
                    for &(_, ty) in locals {
                        self.visit_type_id(ty);
                    }
                    self.visit_blocks(blocks);
                    self.visit_blocks(cleanup_blocks);
                }
                MethodImpl::Extern { .. } | MethodImpl::Missing => {}
            }
        }
    }

    fn visit_blocks(&mut self, blocks: &[BasicBlock]) {
        for block in blocks {
            for &root in block.roots() {
                self.visit_root(root);
            }
            if let Some(handler) = block.handler() {
                self.visit_blocks(handler);
            }
        }
    }

    fn visit_root(&mut self, root_id: Interned<CILRoot>) {
        if !self.visited_roots.insert(root_id) {
            return;
        }
        let root = &self.asm[root_id];
        match root {
            CILRoot::Call(info) => self.visit_method_ref(info.0),
            CILRoot::SetField(info) => self.visit_field(info.0),
            CILRoot::SetStaticField { field, .. } => self.visit_static_field(*field),
            CILRoot::CallI(info) => self.visit_sig(info.1),
            CILRoot::StInd(info) => self.visit_type(info.2),
            CILRoot::CpObj { tpe, .. }
            | CILRoot::InitObj(_, tpe)
            | CILRoot::StElem { elem: tpe, .. } => self.visit_type_id(*tpe),
            _ => {}
        }
        root.visit_nodes(|node| self.visit_node(*node));
        root.visit_child_roots(|child| self.visit_root(*child));
    }

    fn visit_node(&mut self, node_id: Interned<CILNode>) {
        if !self.visited_nodes.insert(node_id) {
            return;
        }
        let node = &self.asm[node_id];
        match node {
            CILNode::Call(info) => self.visit_method_ref(info.0),
            CILNode::LdFtn(mref) => self.visit_method_ref(*mref),
            CILNode::LdField { field, .. } | CILNode::LdFieldAddress { field, .. } => {
                self.visit_field(*field);
            }
            CILNode::LdStaticField(sfld) | CILNode::LdStaticFieldAddress(sfld) => {
                self.visit_static_field(*sfld);
            }
            CILNode::IsInst(_, tpe)
            | CILNode::CheckedCast(_, tpe)
            | CILNode::SizeOf(tpe)
            | CILNode::LdTypeToken(tpe)
            | CILNode::LocAllocAlgined { tpe, .. }
            | CILNode::NewArr { elem: tpe, .. }
            | CILNode::LdElem { elem: tpe, .. }
            | CILNode::UnboxAny { tpe, .. }
            | CILNode::Box { tpe, .. }
            | CILNode::LdInd { tpe, .. } => self.visit_type_id(*tpe),
            CILNode::PtrCast(_, res) => self.visit_type(res.as_type()),
            CILNode::CallI(info) => self.visit_sig(info.1),
            CILNode::Const(cst) => match **cst {
                Const::Null(cref) => self.visit_class_ref(cref),
                Const::ByteBuffer { tpe, .. } => self.visit_type_id(tpe),
                _ => {}
            },
            _ => {}
        }
        node.visit_child_nodes(|child| self.visit_node(*child));
    }

    fn visit_type_id(&mut self, tpe: Interned<Type>) {
        if self.visited_types.insert(tpe) {
            self.visit_type(self.asm[tpe]);
        }
    }

    fn visit_type(&mut self, tpe: Type) {
        match tpe {
            Type::Ptr(inner) | Type::Ref(inner) | Type::PlatformArray { elem: inner, .. } => {
                self.visit_type_id(inner);
            }
            Type::ClassRef(cref) => self.visit_class_ref(cref),
            Type::FnPtr(sig) => self.visit_sig(sig),
            _ => {}
        }
    }

    fn visit_sig(&mut self, sig: Interned<FnSig>) {
        if !self.visited_sigs.insert(sig) {
            return;
        }
        let types: Vec<_> = self.asm[sig].iter_types().collect();
        for ty in types {
            self.visit_type(ty);
        }
    }

    fn visit_field(&mut self, field: Interned<FieldDesc>) {
        if !self.visited_fields.insert(field) {
            return;
        }
        let desc = self.asm[field];
        self.visit_class_ref(desc.owner());
        self.visit_type(desc.tpe());
    }

    fn visit_static_field(&mut self, sfld: Interned<StaticFieldDesc>) {
        if !self.visited_statics.insert(sfld) {
            return;
        }
        let desc = self.asm[sfld];
        self.visit_class_ref(desc.owner());
        self.visit_type(desc.tpe());
        let owner = &self.asm[desc.owner()];
        if owner.asm().is_some_and(|a| &self.asm[a] == "Imre.Managed")
            && &self.asm[owner.name()] == "Imre.Managed.Runtime"
        {
            match &self.asm[desc.name()] {
                "DeoptSentinel" => self.features.has_deopt = true,
                "Arguments" => self.features.has_argv = true,
                _ => {}
            }
        }
    }

    fn visit_class_ref(&mut self, cref: Interned<ClassRef>) {
        if !self.visited_classes.insert(cref) {
            return;
        }
        let class = &self.asm[cref];
        if class.asm().is_some_and(|a| &self.asm[a] == "Imre.Managed") {
            match &self.asm[class.name()] {
                "Imre.Managed.PyByteArray" => self.features.has_bytearray = true,
                "Imre.Managed.PyIntList" => self.features.has_intlist = true,
                "Imre.Managed.StrIntMap" => self.features.has_strintmap = true,
                "Imre.Managed.PyDict" => self.features.has_pydict = true,
                "Imre.Managed.PySet" => self.features.has_pyset = true,
                "Imre.Managed.Instance" => self.features.has_instance = true,
                _ => {}
            }
        }
        let generics = class.generics().to_vec();
        for generic in generics {
            self.visit_type(generic);
        }
    }

    fn visit_method_ref(&mut self, mref: Interned<MethodRef>) {
        if !self.visited_methods.insert(mref) {
            return;
        }
        let method = &self.asm[mref];
        let class_id = method.class();
        let name_id = method.name();
        let sig_id = method.sig();
        let generics = method.generics().to_vec();
        self.visit_class_ref(class_id);
        self.visit_sig(sig_id);
        for generic in generics {
            self.visit_type(generic);
        }
        let class = &self.asm[class_id];
        if !class.asm().is_some_and(|a| &self.asm[a] == "Imre.Managed") {
            return;
        }
        let class_name = &self.asm[class.name()];
        let method_name = &self.asm[name_id];
        match class_name {
            "Imre.Managed.PyIntList" => {
                if method_name.starts_with("Slice") {
                    self.features.has_intlist_slice = true;
                }
            }
            "Imre.Managed.Runtime" => self.record_runtime_method(method_name),
            _ => {}
        }
    }

    fn record_runtime_method(&mut self, name: &str) {
        match name {
            "ByteArrayNew" | "ByteArrayAppend" | "ByteArrayExtend" | "ByteArrayReverse"
            | "IsByteArrayValue" => self.features.has_bytearray = true,
            "EmptyBytes"
            | "BytesFromBase64"
            | "Bytes"
            | "BytesLength"
            | "BytesGetInBounds"
            | "BytesGetSmallAt"
            | "BytesIndexOutOfRange"
            | "IsBytesValue" => {
                self.features.has_bytes = true;
            }
            "OpenBytesRead" | "OpenBytesWrite" | "ReadBytes" | "WriteBytes" => {
                self.features.has_bytes_io = true;
                self.features.has_bytes = true;
            }
            "Encode" | "BytesValidateUtf8" | "Decode" => {
                self.features.has_utf8_codec = true;
                self.features.has_bytes = true;
            }
            "OpenRead" | "OpenWrite" | "Flush" | "Read" | "Write" | "WriteVoid" => {
                self.features.has_text_io = true;
            }
            "WriteTextLf" | "WriteText2" | "WriteText2Lf" | "WriteInt64" | "WriteInt64Lf"
            | "WritePrefixInt64" | "WritePrefixInt64Lf" | "WritePyInt" | "WritePyIntLf"
            | "WritePrefixPyInt" | "WritePrefixPyIntLf" | "WritePairII" | "WritePairIT"
            | "WritePairTI" | "WritePairTT" | "WriteValue" => {
                self.features.has_text_format_writers = true;
                self.features.has_text_io = true;
            }
            "Enter" | "Close" => self.features.has_stream_close = true,
            "Split" | "SplitTextLen" | "SplitTextField" | "SplitIntField" | "SplitLines" => {
                self.features.has_split = true;
            }
            "Argv" => self.features.has_argv = true,
            "Input" | "InputPrompt" => self.features.has_input = true,
            "TryDigitSums" => self.features.has_digit_ops = true,
            "DigitList" => {
                self.features.has_digit_ops = true;
                self.features.has_intlist = true;
            }
            "Slice" | "SliceStep" | "SliceSum" | "SliceSumStep" => {
                self.features.has_slice = true;
            }
            "StringIter" | "NextByte" | "NextByteValue" | "NextString" | "NextCodePointValue" => {
                self.features.has_string_iter = true;
            }
            "NextItem" | "IsNotStop" => self.features.has_iter = true,
            "ListExtendBuffer" | "ListExtendSnapshot" | "ListExtendUnhinted" => {
                self.features.has_list_extend = true;
            }
            "Strip" | "RStrip" | "RStripDefault" => self.features.has_strip = true,
            "Concat2" | "Concat3" | "Concat4" | "NewTextArray" | "SetTextItem" | "ConcatArray" => {
                self.features.has_concat = true;
            }
            "JoinText" => self.features.has_join = true,
            "StartsWithValue" | "StartsWith" => self.features.has_startswith = true,
            "Record" | "RecordLayout" | "RecordWithLayout" | "Field" | "FieldAt" | "SetField"
            | "SetFieldAt" => self.features.has_instance = true,
            "NewDict" => self.features.has_pydict = true,
            "DictGatherStrInt" => {
                self.features.has_dict_gather = true;
                self.features.has_intlist = true;
                self.saw_dict_op = true;
            }
            "DictGatherBytesInt" => {
                self.features.has_dict_gather = true;
                self.features.has_intlist = true;
                self.features.has_bytes = true;
                self.saw_dict_op = true;
            }
            n if n.starts_with("Dict")
                || matches!(
                    n,
                    "IterAdvancePair"
                        | "IterCurrentKey"
                        | "IterCurrentKeyStr"
                        | "IterCurrentValue"
                        | "IterCurrentValuePyInt"
                ) =>
            {
                self.saw_dict_op = true;
            }
            "NewSet" | "SetAdd" | "SetDiscard" | "SetClear" | "SetUpdate" | "SetContainsValue"
            | "SetIter" | "KeySet" | "KeyUnion" | "KeyIntersection" | "KeyDifference"
            | "IsSetValue" => {
                self.features.has_pyset = true;
            }
            _ => {}
        }
    }
}
