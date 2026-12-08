//! The binary's C entry points over the rules: pronto-cli-abi's, unchanged.
#![no_std]

pronto_cli_abi::export_with_guest!(prontobox::applet_with_guest);
