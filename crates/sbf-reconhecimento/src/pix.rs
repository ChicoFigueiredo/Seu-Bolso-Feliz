//! A prova de um Pix: o documento do favorecido e o ID do Pix (spec 18, F4, D5 e D8).
//!
//! - O CPF/CNPJ que o comprovante imprime vem **mascarado** (`***.123.456-**`); o do débito
//!   do extrato vem inteiro. [`confere_documento`] compara só as posições que o comprovante
//!   mostra: bater é uma prova a mais, divergir descarta o débito.
//! - O **ID do Pix** (`id_transacao`, o `endToEndId`) que o padrão extraiu do comprovante é a
//!   chave da prova: dois comprovantes com o mesmo ID, ligados à mesma ocorrência, são **a
//!   mesma prova**. O código de autenticação do comprovante nunca casa nada.
//!
//! O ID do Pix de um documento já ligado não mora no planejamento (sem migração nova): vem do
//! que o padrão extraiu, gravado na proposta do catálogo de regras, chaveada pelo sha256 do
//! documento. Nada daqui vai para log ou erro.

use sbf_planejamento::{AlvoDoDocumento, DocumentoVinculado, ErroDoPlanejamento, Planejamento};
use sbf_regras::catalogo::Catalogo;
use sbf_regras::{Reconhecimento, Valor};

/// O campo do comprovante que carrega o ID do Pix (nome estável do padrão de fábrica).
pub const CAMPO_ID_DO_PIX: &str = "id_transacao";

/// O campo do comprovante que carrega o documento (mascarado) do favorecido.
pub const CAMPO_DOCUMENTO_DO_FAVORECIDO: &str = "documento_favorecido";

/// Quantos dígitos o comprovante precisa mostrar para a comparação valer. Menos que isso é
/// quase um palpite: vira [`Conferencia::SemBase`].
pub const MINIMO_DE_DIGITOS_VISIVEIS: usize = 4;

/// O menor ID do Pix que se aceita como chave (o `endToEndId` tem 32 caracteres; o padrão de
/// fábrica lê de 20 a 40). O código de autenticação, mais curto, nunca passa.
const TAMANHO_MINIMO_DO_ID: usize = 20;

/// O resultado de comparar o documento mascarado do comprovante com o do débito.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conferencia {
    /// Todos os dígitos visíveis batem com o documento do débito.
    Bate,
    /// Algum dígito visível difere, ou o tamanho não é o mesmo (CPF contra CNPJ).
    Diverge,
    /// Não dá para comparar: falta um dos lados, ou o comprovante mostra dígitos de menos.
    SemBase,
}

/// Só os dígitos de `texto`.
#[must_use]
pub fn so_digitos(texto: &str) -> String {
    texto.chars().filter(char::is_ascii_digit).collect()
}

fn separador(c: char) -> bool {
    c.is_whitespace() || matches!(c, '.' | '-' | '/' | '_')
}

/// Compara o documento como o comprovante o mostra (`***.123.456-**`: `*`, `x` ou qualquer
/// símbolo escondem o dígito; pontos, traços e barras são separadores) com o documento inteiro
/// do débito. Só as posições visíveis contam.
#[must_use]
pub fn confere_documento(mascarado: &str, completo: &str) -> Conferencia {
    let posicoes: Vec<Option<char>> = mascarado
        .chars()
        .filter(|c| !separador(*c))
        .map(|c| c.is_ascii_digit().then_some(c))
        .collect();
    let inteiro: Vec<char> = so_digitos(completo).chars().collect();
    let visiveis = posicoes.iter().flatten().count();
    if inteiro.is_empty() || visiveis < MINIMO_DE_DIGITOS_VISIVEIS {
        return Conferencia::SemBase;
    }
    if posicoes.len() != inteiro.len() {
        return Conferencia::Diverge;
    }
    let bate = posicoes
        .iter()
        .zip(&inteiro)
        .all(|(m, c)| m.is_none_or(|m| m == *c));
    if bate {
        Conferencia::Bate
    } else {
        Conferencia::Diverge
    }
}

/// O ID do Pix de um reconhecimento (`id_transacao`), aparado. `None` quando o padrão não o
/// extraiu ou ele é curto demais para ser um ID de verdade.
#[must_use]
pub fn id_do_pix_do_reconhecimento(rec: &Reconhecimento) -> Option<String> {
    match rec.campos.get(CAMPO_ID_DO_PIX).map(|c| &c.valor) {
        Some(Valor::Texto(t)) => id_valido(t),
        _ => None,
    }
}

/// O ID do Pix em forma de comparar (sem espaços, maiúsculo), se tem o tamanho de um ID.
#[must_use]
pub fn id_valido(texto: &str) -> Option<String> {
    let t: String = texto
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_uppercase();
    (t.len() >= TAMANHO_MINIMO_DO_ID).then_some(t)
}

/// De onde sai o ID do Pix de um documento já guardado (pelo sha256). O catálogo de regras é
/// a fonte de verdade ([`Catalogo`]); os testes usam um mapa.
pub trait IdsDoPix {
    /// O ID do Pix (já em forma de comparar, ver [`id_valido`]) do documento, se o padrão o
    /// extraiu.
    fn id_do_pix(&self, sha256: &str) -> Option<String>;
}

impl IdsDoPix for Catalogo {
    fn id_do_pix(&self, sha256: &str) -> Option<String> {
        id_do_pix_do_documento(self, sha256)
    }
}

/// O ID do Pix que o padrão extraiu do documento de `sha256`, se o catálogo o guardou. A
/// execução mais recente com o campo vale.
#[must_use]
pub fn id_do_pix_do_documento(catalogo: &Catalogo, sha256: &str) -> Option<String> {
    catalogo
        .propostas_da_entrada(sha256)
        .ok()?
        .iter()
        .rev()
        .find_map(|p| id_do_pix_do_reconhecimento(&p.conteudo))
}

/// O documento **já ligado a esta ocorrência** que é a mesma prova que o de `sha256`: outro
/// sha256, mesmo ID do Pix. `None` quando o documento não tem ID do Pix ou nenhum outro ligado
/// tem o mesmo (o código de autenticação nunca entra).
///
/// `id_do_novo` é o ID que o chamador já leu do documento novo (os campos da ordem ou do
/// reconhecimento); sem ele, vale o que `ids` guardou.
///
/// # Errors
/// O erro do planejamento ao ler os documentos da ocorrência.
pub fn mesma_prova_do_pix(
    plan: &dyn Planejamento,
    ids: &dyn IdsDoPix,
    alvo: &AlvoDoDocumento,
    sha256: &str,
    id_do_novo: Option<&str>,
) -> Result<Option<DocumentoVinculado>, ErroDoPlanejamento> {
    let novo = id_do_novo
        .and_then(id_valido)
        .or_else(|| ids.id_do_pix(sha256));
    let Some(novo) = novo else {
        return Ok(None);
    };
    let ligados = plan.documentos(alvo)?;
    Ok(ligados
        .into_iter()
        .filter(|d| d.sha256 != sha256 && !d.desvinculado && d.alvo == *alvo)
        .find(|d| ids.id_do_pix(&d.sha256).is_some_and(|id| id == novo)))
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn so_as_posicoes_visiveis_contam() {
        let cpf = "000.123.456-78";
        assert_eq!(confere_documento("***.123.456-**", cpf), Conferencia::Bate);
        assert_eq!(
            confere_documento("***.123.457-**", cpf),
            Conferencia::Diverge
        );
        // O mesmo recorte em outra posição não é o mesmo documento.
        assert_eq!(
            confere_documento("***.123.456-**", "123.456.000-78"),
            Conferencia::Diverge
        );
        assert_eq!(confere_documento("000.123.456-78", cpf), Conferencia::Bate);
        assert_eq!(confere_documento("00012345678", cpf), Conferencia::Bate);
        assert_eq!(
            confere_documento("•••.123.456-••", cpf),
            Conferencia::Bate,
            "qualquer símbolo esconde o dígito"
        );
    }

    #[test]
    fn cpf_nao_e_cnpj_e_pouco_digito_nao_e_base() {
        assert_eq!(
            confere_documento("***.123.456-**", "00.123.456/0001-99"),
            Conferencia::Diverge
        );
        assert_eq!(
            confere_documento("***.***.4**-**", "000.123.456-78"),
            Conferencia::SemBase
        );
        assert_eq!(
            confere_documento("***.***.***-**", "x"),
            Conferencia::SemBase
        );
        assert_eq!(
            confere_documento("***.123.456-**", ""),
            Conferencia::SemBase
        );
    }

    #[test]
    fn o_id_do_pix_precisa_ter_tamanho_de_id() {
        assert_eq!(
            id_valido("e00000000 202611101432abcde12345").as_deref(),
            Some("E00000000202611101432ABCDE12345")
        );
        // O código de autenticação (8 a 16 caracteres) não é ID do Pix.
        assert_eq!(id_valido("1A2B3C4D5E6F7A8B"), None);
        assert_eq!(id_valido("ABC123XYZ"), None);
    }
}
