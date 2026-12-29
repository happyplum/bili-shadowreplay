#[cfg(not(test))]
#[macro_export]
macro_rules! state_type {
    () => {
        TauriState<'_, State>
    };
}

#[cfg(test)]
#[macro_export]
macro_rules! state_type {
    () => {
        State
    };
}
