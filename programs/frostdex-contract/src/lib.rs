use anchor_lang::prelude::*;
use anchor_spl::token::{self, Mint, Token, TokenAccount};

// عنوان محفظتك الثابت – سيستقبل كل الرسوم (15% تداول، 20% Initial Buy، الخيارات المتقدمة)
declare_id!("EPAZFYgj87LuUBP8JaAs3EiJvsTQnh2EoMtmSvC7iEzZ");

// ثوابت Bonding Curve
const VIRTUAL_SOL_RESERVES: u64 = 30_000_000_000;          // 30 SOL
const VIRTUAL_TOKEN_RESERVES: u64 = 1_000_000_000_000;    // 1 مليار توكن
const GRADUATION_TARGET_SOL: u64 = 85_000_000_000;        // 85 SOL
const PLATFORM_FEE_BPS: u64 = 1500;                       // 15% (1500 نقطة أساس)
const INITIAL_BUY_FEE_BPS: u64 = 2000;                    // 20% (2000 نقطة أساس)

// رسوم الخيارات المتقدمة (بالـ lamports)
const FEE_REVOKE_MINT: u64 = 0_050_000_000;    // 0.05 SOL
const FEE_REVOKE_FREEZE: u64 = 0_030_000_000;  // 0.03 SOL
const FEE_IMMUTABLE_METADATA: u64 = 0_020_000_000; // 0.02 SOL

#[program]
pub mod frostdex_contract {
    use super::*;

    /// إنشاء توكن جديد مع Bonding Curve
    pub fn create_token(
        ctx: Context<CreateToken>,
        name: String,
        symbol: String,
        uri: String,
        revoke_mint: bool,
        revoke_freeze: bool,
        immutable_metadata: bool,
    ) -> Result<()> {
        let bonding = &mut ctx.accounts.bonding_curve;
        bonding.authority = ctx.accounts.creator.key();
        bonding.token_mint = ctx.accounts.token_mint.key();
        bonding.name = name;
        bonding.symbol = symbol;
        bonding.uri = uri;
        bonding.virtual_sol_reserves = VIRTUAL_SOL_RESERVES;
        bonding.virtual_token_reserves = VIRTUAL_TOKEN_RESERVES;
        bonding.real_sol_reserves = 0;
        bonding.real_token_reserves = 0;
        bonding.complete = false;
        bonding.platform_fee_recipient = FEE_RECIPIENT;
        bonding.initial_buy_executed = false;

        // تحصيل رسوم الخيارات المتقدمة وتحويلها إلى عنوان FEE_RECIPIENT
        let mut total_fee = 0;
        if revoke_mint {
            total_fee += FEE_REVOKE_MINT;
        }
        if revoke_freeze {
            total_fee += FEE_REVOKE_FREEZE;
        }
        if immutable_metadata {
            total_fee += FEE_IMMUTABLE_METADATA;
        }
        if total_fee > 0 {
            **ctx.accounts.fee_recipient.try_borrow_mut_lamports()? += total_fee;
            **ctx.accounts.creator.try_borrow_mut_lamports()? -= total_fee;
        }

        emit!(TokenCreated {
            bonding_curve: bonding.key(),
            creator: ctx.accounts.creator.key(),
            name,
            symbol,
        });
        Ok(())
    }

    /// شراء توكنات (15% رسوم)
    pub fn buy(ctx: Context<Buy>, amount_sol: u64) -> Result<()> {
        let bonding = &mut ctx.accounts.bonding_curve;
        require!(!bonding.complete, ErrorCode::AlreadyGraduated);

        let fee = amount_sol * PLATFORM_FEE_BPS / 10000;
        let amount_after_fee = amount_sol - fee;

        let k = (bonding.virtual_sol_reserves as u128) * (bonding.virtual_token_reserves as u128);
        let new_sol = bonding.virtual_sol_reserves as u128 + amount_after_fee as u128;
        let new_tokens = k / new_sol;
        let tokens_out = bonding.virtual_token_reserves as u128 - new_tokens;

        bonding.virtual_sol_reserves += amount_after_fee;
        bonding.virtual_token_reserves = new_tokens as u64;
        bonding.real_sol_reserves += amount_after_fee;
        bonding.real_token_reserves += tokens_out as u64;

        // تحويل الرسوم إلى FEE_RECIPIENT
        **ctx.accounts.fee_recipient.try_borrow_mut_lamports()? += fee;
        **ctx.accounts.user.try_borrow_mut_lamports()? -= fee;

        let seeds = &[
            b"bonding_curve",
            bonding.token_mint.as_ref(),
            &[ctx.bumps.bonding_curve],
        ];
        token::mint_to(
            CpiContext::new_with_signer(
                ctx.accounts.token_program.to_account_info(),
                token::MintTo {
                    mint: ctx.accounts.token_mint.to_account_info(),
                    to: ctx.accounts.user_token_account.to_account_info(),
                    authority: bonding.to_account_info(),
                },
                &[&seeds[..]],
            ),
            tokens_out as u64,
        )?;

        if bonding.virtual_sol_reserves >= GRADUATION_TARGET_SOL && !bonding.complete {
            bonding.complete = true;
        }

        emit!(Trade {
            user: ctx.accounts.user.key(),
            is_buy: true,
            amount_sol: amount_after_fee,
            amount_tokens: tokens_out as u64,
            fee,
        });
        Ok(())
    }

    /// بيع توكنات (15% رسوم)
    pub fn sell(ctx: Context<Sell>, amount_tokens: u64) -> Result<()> {
        let bonding = &mut ctx.accounts.bonding_curve;
        require!(!bonding.complete, ErrorCode::AlreadyGraduated);

        let k = (bonding.virtual_sol_reserves as u128) * (bonding.virtual_token_reserves as u128);
        let new_tokens = bonding.virtual_token_reserves as u128 + amount_tokens as u128;
        let new_sol = k / new_tokens;
        let gross_sol_out = bonding.virtual_sol_reserves as u128 - new_sol;
        let fee = (gross_sol_out as u64) * PLATFORM_FEE_BPS / 10000;
        let sol_out = (gross_sol_out as u64) - fee;

        bonding.virtual_sol_reserves -= sol_out + fee;
        bonding.virtual_token_reserves += amount_tokens;
        bonding.real_sol_reserves -= sol_out + fee;
        bonding.real_token_reserves -= amount_tokens;

        // تحويل الرسوم إلى FEE_RECIPIENT
        **ctx.accounts.fee_recipient.try_borrow_mut_lamports()? += fee;

        token::burn(
            CpiContext::new(
                ctx.accounts.token_program.to_account_info(),
                token::Burn {
                    mint: ctx.accounts.token_mint.to_account_info(),
                    from: ctx.accounts.user_token_account.to_account_info(),
                    authority: ctx.accounts.user.to_account_info(),
                },
            ),
            amount_tokens,
        )?;

        // تحويل قيمة SOL الصافية إلى المستخدم
        **ctx.accounts.user.try_borrow_mut_lamports()? += sol_out;

        emit!(Trade {
            user: ctx.accounts.user.key(),
            is_buy: false,
            amount_sol: sol_out,
            amount_tokens,
            fee,
        });
        Ok(())
    }

    /// الشراء الأولي (Initial Buy) من منشئ التوكن – 20% رسوم
    pub fn initial_buy(ctx: Context<InitialBuy>, amount_sol: u64) -> Result<()> {
        let bonding = &mut ctx.accounts.bonding_curve;
        require!(!bonding.initial_buy_executed, ErrorCode::InitialBuyAlreadyExecuted);
        bonding.initial_buy_executed = true;

        let fee = amount_sol * INITIAL_BUY_FEE_BPS / 10000;
        let amount_after_fee = amount_sol - fee;

        let k = (bonding.virtual_sol_reserves as u128) * (bonding.virtual_token_reserves as u128);
        let new_sol = bonding.virtual_sol_reserves as u128 + amount_after_fee as u128;
        let new_tokens = k / new_sol;
        let tokens_out = bonding.virtual_token_reserves as u128 - new_tokens;

        bonding.virtual_sol_reserves += amount_after_fee;
        bonding.virtual_token_reserves = new_tokens as u64;
        bonding.real_sol_reserves += amount_after_fee;
        bonding.real_token_reserves += tokens_out as u64;

        // تحويل الرسوم (20%) إلى FEE_RECIPIENT
        **ctx.accounts.fee_recipient.try_borrow_mut_lamports()? += fee;
        **ctx.accounts.user.try_borrow_mut_lamports()? -= fee;

        let seeds = &[
            b"bonding_curve",
            bonding.token_mint.as_ref(),
            &[ctx.bumps.bonding_curve],
        ];
        token::mint_to(
            CpiContext::new_with_signer(
                ctx.accounts.token_program.to_account_info(),
                token::MintTo {
                    mint: ctx.accounts.token_mint.to_account_info(),
                    to: ctx.accounts.user_token_account.to_account_info(),
                    authority: bonding.to_account_info(),
                },
                &[&seeds[..]],
            ),
            tokens_out as u64,
        )?;
        Ok(())
    }

    // يمكن إضافة دوال الخيارات المتقدمة (Revoke Mint, Freeze, Metadata) لاحقاً
}

// تعريفات الحسابات (Accounts)

#[derive(Accounts)]
pub struct CreateToken<'info> {
    #[account(
        init,
        payer = creator,
        space = 8 + std::mem::size_of::<BondingCurve>(),
        seeds = [b"bonding_curve", token_mint.key().as_ref()],
        bump
    )]
    pub bonding_curve: Account<'info, BondingCurve>,
    #[account(mut)]
    pub creator: Signer<'info>,
    #[account(mut)]
    pub token_mint: Account<'info, Mint>,
    /// CHECK: مستلم الرسوم – يجب أن يطابق العنوان الثابت FEE_RECIPIENT
    #[account(constraint = fee_recipient.key() == FEE_RECIPIENT @ ErrorCode::InvalidFeeRecipient)]
    pub fee_recipient: AccountInfo<'info>,
    pub system_program: Program<'info, System>,
    pub token_program: Program<'info, Token>,
}

#[derive(Accounts)]
pub struct Buy<'info> {
    #[account(
        mut,
        seeds = [b"bonding_curve", token_mint.key().as_ref()],
        bump
    )]
    pub bonding_curve: Account<'info, BondingCurve>,
    #[account(mut)]
    pub token_mint: Account<'info, Mint>,
    #[account(mut)]
    pub user: Signer<'info>,
    #[account(
        init_if_needed,
        payer = user,
        associated_token::mint = token_mint,
        associated_token::authority = user
    )]
    pub user_token_account: Account<'info, TokenAccount>,
    /// CHECK: مستلم الرسوم – يجب أن يطابق العنوان الثابت FEE_RECIPIENT
    #[account(constraint = fee_recipient.key() == FEE_RECIPIENT @ ErrorCode::InvalidFeeRecipient)]
    pub fee_recipient: AccountInfo<'info>,
    pub token_program: Program<'info, Token>,
    pub associated_token_program: Program<'info, anchor_spl::associated_token::AssociatedToken>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct Sell<'info> {
    #[account(
        mut,
        seeds = [b"bonding_curve", token_mint.key().as_ref()],
        bump
    )]
    pub bonding_curve: Account<'info, BondingCurve>,
    #[account(mut)]
    pub token_mint: Account<'info, Mint>,
    #[account(mut)]
    pub user: Signer<'info>,
    #[account(
        mut,
        associated_token::mint = token_mint,
        associated_token::authority = user
    )]
    pub user_token_account: Account<'info, TokenAccount>,
    /// CHECK: مستلم الرسوم – يجب أن يطابق العنوان الثابت FEE_RECIPIENT
    #[account(constraint = fee_recipient.key() == FEE_RECIPIENT @ ErrorCode::InvalidFeeRecipient)]
    pub fee_recipient: AccountInfo<'info>,
    pub token_program: Program<'info, Token>,
}

#[derive(Accounts)]
pub struct InitialBuy<'info> {
    #[account(
        mut,
        seeds = [b"bonding_curve", token_mint.key().as_ref()],
        bump
    )]
    pub bonding_curve: Account<'info, BondingCurve>,
    #[account(mut)]
    pub token_mint: Account<'info, Mint>,
    #[account(mut)]
    pub user: Signer<'info>,
    #[account(
        init_if_needed,
        payer = user,
        associated_token::mint = token_mint,
        associated_token::authority = user
    )]
    pub user_token_account: Account<'info, TokenAccount>,
    /// CHECK: مستلم الرسوم – يجب أن يطابق العنوان الثابت FEE_RECIPIENT
    #[account(constraint = fee_recipient.key() == FEE_RECIPIENT @ ErrorCode::InvalidFeeRecipient)]
    pub fee_recipient: AccountInfo<'info>,
    pub token_program: Program<'info, Token>,
    pub associated_token_program: Program<'info, anchor_spl::associated_token::AssociatedToken>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct AdvancedOption<'info> {
    #[account(mut)]
    pub authority: Signer<'info>,
    #[account(mut)]
    pub token_mint: Account<'info, Mint>,
    pub token_program: Program<'info, Token>,
}

#[account]
pub struct BondingCurve {
    pub authority: Pubkey,
    pub token_mint: Pubkey,
    pub name: String,
    pub symbol: String,
    pub uri: String,
    pub virtual_sol_reserves: u64,
    pub virtual_token_reserves: u64,
    pub real_sol_reserves: u64,
    pub real_token_reserves: u64,
    pub complete: bool,
    pub platform_fee_recipient: Pubkey,
    pub initial_buy_executed: bool,
}

#[event]
pub struct TokenCreated {
    pub bonding_curve: Pubkey,
    pub creator: Pubkey,
    pub name: String,
    pub symbol: String,
}

#[event]
pub struct Trade {
    pub user: Pubkey,
    pub is_buy: bool,
    pub amount_sol: u64,
    pub amount_tokens: u64,
    pub fee: u64,
}

#[error_code]
pub enum ErrorCode {
    AlreadyGraduated,
    InitialBuyAlreadyExecuted,
    InvalidFeeRecipient,
}
