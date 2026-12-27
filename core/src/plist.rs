//! Property lists, the settings files of macOS.

use core_foundation::{
    array::CFArray,
    base::{CFType, TCFType as _},
    boolean::CFBoolean,
    data::CFData,
    dictionary::CFDictionary,
    number::CFNumber,
    propertylist,
    string::CFString,
};

pub type Table = CFDictionary<CFString, CFType>;

pub fn read(bytes: &[u8]) -> Option<Table> {
    let data = CFData::from_buffer(bytes);
    let (list, _) = propertylist::create_with_data(data, propertylist::kCFPropertyListImmutable).ok()?;
    // SAFETY: the list is ours by the create rule.
    let value = unsafe { CFType::wrap_under_create_rule(list) };
    let table = value.downcast_into::<CFDictionary>()?;
    // SAFETY: the keys of a property list are text, and any value is a CFType.
    Some(unsafe { CFDictionary::wrap_under_get_rule(table.as_concrete_TypeRef()) })
}

pub fn text(table: &Table, key: &str) -> Option<String> {
    Some(table.find(CFString::new(key))?.downcast::<CFString>()?.to_string())
}

pub fn number(table: &Table, key: &str) -> Option<i64> {
    table.find(CFString::new(key))?.downcast::<CFNumber>()?.to_i64()
}

pub fn flag(table: &Table, key: &str) -> Option<bool> {
    Some(table.find(CFString::new(key))?.downcast::<CFBoolean>()?.into())
}

/// The texts in a list.
pub fn texts(table: &Table, key: &str) -> Vec<String> {
    let Some(list) = table.find(CFString::new(key)).and_then(|list| list.downcast::<CFArray>()) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|item| {
            // SAFETY: a property list only holds CFTypes.
            let item = unsafe { CFType::wrap_under_get_rule(*item) };
            Some(item.downcast::<CFString>()?.to_string())
        })
        .collect()
}

pub fn first(table: &Table, key: &str) -> Option<String> {
    texts(table, key).into_iter().next()
}
