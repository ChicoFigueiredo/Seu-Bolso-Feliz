//! Erros do crate. Nenhuma mensagem leva segredo, id de conexão ou conteúdo de resposta.

/// Falhas da coleta.
#[derive(Debug, thiserror::Error)]
pub enum Erro {
    /// Não há client id e secret no chaveiro nem no ambiente.
    #[error("faltam as credenciais da Pluggy (rode `sbf pluggy credencial`)")]
    SemCredenciais,
    /// A Pluggy recusou a credencial.
    #[error("a Pluggy recusou a credencial")]
    Autorizacao,
    /// Rede.
    #[error("sem resposta da Pluggy ({0})")]
    Rede(String),
    /// A API respondeu com erro; `caminho` é só o recurso (`/accounts`).
    #[error("a Pluggy respondeu {status} em {caminho}")]
    Api { status: u16, caminho: String },
    /// Resposta que não se entende.
    #[error("resposta inesperada da Pluggy em {0}")]
    Resposta(String),
    /// Banco do inventário.
    #[error("falha no banco: {0}")]
    Banco(#[from] rusqlite::Error),
    /// Disco.
    #[error("falha de disco: {0}")]
    Disco(#[from] std::io::Error),
    /// `pluggy.json` ou argumento inválido.
    #[error("{0}")]
    Configuracao(String),
    /// Passou do prazo.
    #[error("a coleta passou do prazo")]
    Prazo,
    /// Pediram para parar.
    #[error("cancelado")]
    Cancelado,
}

/// Resultado do crate.
pub type Resultado<T> = Result<T, Erro>;
