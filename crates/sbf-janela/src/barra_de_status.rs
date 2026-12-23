//! O que a barra de status (e a Oficina) mostram sobre esta estação.

/// O que a barra de status mostra. O que ainda não existe fica `None` e aparece como "—".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EstadoDaBarra {
    /// O inventário aberto ("Modo demonstração · dados fictícios", ou o caminho do banco).
    pub inventario: String,
    /// "aberto" ou "fechado".
    pub chaveiro: Option<String>,
    /// Se o disco do cofre é cifrado: "sim", "não" ou "não se sabe" (ADR-015).
    pub disco_cifrado: Option<String>,
    /// O texto do aviso de disco sem cifra (`sbf_disco::texto_do_aviso`). Com ele, a
    /// barra mostra o aviso com ícone e texto, e o texto inteiro no tooltip.
    pub aviso_de_disco: Option<String>,
    pub ultima_copia: Option<String>,
    /// O estado do worker local (`sbf worker`): "Worker: rodando · coleta há 5 min · fila 12"
    /// ou "Worker: parado". `None` na demonstração (não há worker).
    pub worker: Option<String>,
    /// Selo à direita do título ("Demonstração · dados fictícios").
    pub selo: Option<String>,
}
