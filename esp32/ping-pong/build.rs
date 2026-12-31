fn main() -> Result<(), String> {
    embuild::espidf::sysenv::output();
    keel_esp32::secrets::give_to_program()
}
