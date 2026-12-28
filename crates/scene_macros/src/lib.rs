use proc_macro::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, Fields, LitInt, LitStr, parse_macro_input};

/// Implements `scene::Component` for a struct whose fields all implement `scene::Field`.
///
/// `#[component(name = "snake_case", version = 1)]` names the type and its schema version. A
/// project that only depends on `anchor` adds `crate = anchor::scene`, because the generated code
/// names `::scene` by default. Field names come from the struct, kinds from the field types.
/// `default` additionally makes the type creatable by the dynamic path
/// (`Component::default_value`), which requires `Default`; a script can then add the component
/// with `set_component` on an entity that does not have it yet.
#[proc_macro_derive(Component, attributes(component))]
pub fn derive_component(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand(input)
        .unwrap_or_else(|err| err.to_compile_error())
        .into()
}

fn is_option(ty: &syn::Type) -> bool {
    let syn::Type::Path(path) = ty else {
        return false;
    };
    path.path
        .segments
        .last()
        .is_some_and(|segment| segment.ident == "Option")
}

fn expand(input: DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
    let name = &input.ident;
    let mut component_name = None;
    let mut version = quote!(1u16);
    let mut root = quote!(::scene);
    let mut default = false;
    for attribute in &input.attrs {
        if !attribute.path().is_ident("component") {
            continue;
        }
        attribute.parse_nested_meta(|meta| {
            if meta.path.is_ident("name") {
                let value: LitStr = meta.value()?.parse()?;
                component_name = Some(value);
                Ok(())
            } else if meta.path.is_ident("version") {
                let value: LitInt = meta.value()?.parse()?;
                version = quote!(#value as u16);
                Ok(())
            } else if meta.path.is_ident("crate") {
                let value: syn::Path = meta.value()?.parse()?;
                root = quote!(#value);
                Ok(())
            } else if meta.path.is_ident("default") {
                let value: syn::LitBool = meta.value()?.parse()?;
                default = value.value;
                Ok(())
            } else {
                Err(meta.error("unknown component attribute"))
            }
        })?;
    }
    let Some(component_name) = component_name else {
        return Err(syn::Error::new_spanned(
            name,
            "missing #[component(name = \"...\")]",
        ));
    };
    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new_spanned(
            name,
            "Component derives need a struct",
        ));
    };
    let Fields::Named(fields) = &data.fields else {
        return Err(syn::Error::new_spanned(
            name,
            "Component derives need named fields",
        ));
    };
    let mut field_names = Vec::new();
    let mut field_types = Vec::new();
    for field in &fields.named {
        let Some(ident) = &field.ident else {
            continue;
        };
        field_names.push(ident.clone());
        field_types.push(field.ty.clone());
    }
    let fields_schema = field_names
        .iter()
        .zip(field_types.iter())
        .map(|(ident, ty)| {
            let optional = is_option(ty);
            quote! {
                {
                    let field = #root::FieldSchema::new(
                        stringify!(#ident),
                        <#ty as #root::Field>::KIND,
                    )
                    .variants(<#ty as #root::Field>::VARIANTS);
                    if #optional { field.optional() } else { field }
                },
            }
        });
    let schema_fields = quote! {
        &[#(#fields_schema)*]
    };
    let getters = field_names.iter().map(|ident| {
        quote! {
            if field.name == stringify!(#ident) {
                return Some(#root::Field::to_value(&self.#ident));
            }
        }
    });
    let setters = field_names
        .iter()
        .zip(field_types.iter())
        .map(|(ident, ty)| {
            quote! {
                if field.name == stringify!(#ident) {
                    self.#ident = <#ty as #root::Field>::from_value(value)
                        .ok_or(#root::FieldValueError::Kind)?;
                    return Ok(());
                }
            }
        });
    let default_value = if default {
        quote! {
            fn default_value() -> Option<Self> {
                Some(<Self as std::default::Default>::default())
            }
        }
    } else {
        quote! {}
    };
    Ok(quote! {
        impl #root::Component for #name {
            const KEY: #root::ComponentKey = #root::ComponentKey::new(#component_name);
            const VERSION: u16 = #version;
            const FIELDS: &'static [#root::FieldSchema] = #schema_fields;

            fn schema() -> &'static #root::ComponentSchema {
                static SCHEMA: std::sync::OnceLock<#root::ComponentSchema> =
                    std::sync::OnceLock::new();
                SCHEMA.get_or_init(|| {
                    #root::ComponentSchema::new(#component_name, Self::VERSION, Self::FIELDS)
                })
            }

            fn get_field(
                &self,
                field: &'static #root::FieldSchema,
            ) -> Option<#root::FieldValue> {
                #(#getters)*
                None
            }

            fn set_field(
                &mut self,
                field: &'static #root::FieldSchema,
                value: &#root::FieldValue,
            ) -> Result<(), #root::FieldValueError> {
                #(#setters)*
                Err(#root::FieldValueError::UnknownField)
            }

            #default_value
        }
    })
}
